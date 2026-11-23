//! GPU radix sort of `u32` keys with `u32` values (ascending, stable), over
//! the keys' low 16 or 32 bits.
//!
//! Written without subgroup operations so it runs on every WebGPU device. See
//! `radix_sort.wgsl` for how a pass works.

use wgpu::util::DeviceExt as _;

/// Must match `BLOCK` and `SCAN_BLOCK` in `radix_sort.wgsl`.
const BLOCK: u32 = 2048;
const SCAN_BLOCK: u32 = 512;
const WORKGROUP: u32 = 256;
/// The bits of the key a pass sorts by (`radix_sort.wgsl`'s digits).
const DIGIT_BITS: u32 = 8;

/// Mirrors `Params` in `radix_sort.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    shift: u32,
    len: u32,
    _pad: [u32; 2],
}

/// The sort pipelines. Create once per device.
pub struct RadixSorter {
    args: wgpu::ComputePipeline,
    count: wgpu::ComputePipeline,
    scan: wgpu::ComputePipeline,
    add_sums: wgpu::ComputePipeline,
    scatter: wgpu::ComputePipeline,
}

/// Buffers and bind groups for sorting up to `capacity` key/value pairs.
///
/// Fill the first `len` entries of [`SortBuffers::keys`] and
/// [`SortBuffers::values`], call [`RadixSorter::encode`], and they end up
/// sorted by key. `len` is read from [`SortBuffers::len`] on the GPU, so a
/// shader can write it.
pub struct SortBuffers {
    pub keys: wgpu::Buffer,
    pub values: wgpu::Buffer,
    /// The ping-pong halves of `keys` and `values`, otherwise held only by
    /// the passes' bind groups: kept here for [`SortBuffers::destroy`].
    tmp: [wgpu::Buffer; 2],
    /// How many pairs to sort, in the first `u32`; at most the capacity.
    pub len: wgpu::Buffer,
    args: wgpu::BindGroup,
    /// Indirect dispatch arguments of `count` and `scatter`, made from `len`.
    dispatch: wgpu::Buffer,
    passes: Vec<PassBindGroups>,
    scan_levels: Vec<ScanLevel>,
}

impl SortBuffers {
    /// Frees the per-pair buffers now (once the GPU is done with them),
    /// although bind groups still refer to them: they can't be used again.
    pub fn destroy(&self) {
        for buffer in [&self.keys, &self.values, &self.tmp[0], &self.tmp[1]] {
            buffer.destroy();
        }
    }

    /// Sets how many pairs are sorted, up to the capacity allocated.
    #[cfg(test)]
    pub fn set_len(&self, queue: &wgpu::Queue, len: u32) {
        assert!(
            u64::from(len) * 4 <= self.keys.size(),
            "sort length beyond capacity"
        );
        queue.write_buffer(&self.len, 0, bytemuck::bytes_of(&len));
    }
}

struct PassBindGroups {
    count: wgpu::BindGroup,
    scatter: wgpu::BindGroup,
}

/// One level of the hierarchical prefix sum over the digit histogram.
struct ScanLevel {
    len: u32,
    scan: wgpu::BindGroup,
    /// Adds the next level's block sums back in; `None` on the last level.
    add_sums: Option<wgpu::BindGroup>,
}

impl RadixSorter {
    pub fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::include_wgsl!("radix_sort.wgsl"));
        // `layout: None` asks wgpu to derive each pipeline's bind group layout
        // from the bindings its entry point actually uses.
        let pipeline = |entry_point| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry_point),
                layout: None,
                module: &module,
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        Self {
            args: pipeline("args"),
            count: pipeline("count"),
            scan: pipeline("scan"),
            add_sums: pipeline("add_sums"),
            scatter: pipeline("scatter"),
        }
    }

    /// Allocates buffers for sorting up to `capacity` pairs (initially all of
    /// them; see [`SortBuffers::len`]) by the low `key_bits` bits of their
    /// keys, 16 or 32: the bits above must be zero. Each 8 bits take a pass,
    /// and an even number of them leaves the result where it started.
    /// `keys` and `values` get `extra_usage` on top of what the sort needs
    /// (e.g. `COPY_DST`).
    pub fn create_buffers(
        &self,
        device: &wgpu::Device,
        capacity: u32,
        key_bits: u32,
        extra_usage: wgpu::BufferUsages,
    ) -> SortBuffers {
        assert!(
            matches!(key_bits, 16 | 32),
            "sorts 16 or 32 key bits, not {key_bits}"
        );
        let storage = |label, words: u32, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                // Zero-sized buffers can't be bound.
                size: u64::from(words.max(1)) * 4,
                usage: wgpu::BufferUsages::STORAGE | usage,
                mapped_at_creation: false,
            })
        };
        let io_usage = extra_usage | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST;
        let keys = storage("sort keys", capacity, io_usage);
        let values = storage("sort values", capacity, io_usage);
        let keys_tmp = storage("sort keys tmp", capacity, wgpu::BufferUsages::empty());
        let values_tmp = storage("sort values tmp", capacity, wgpu::BufferUsages::empty());

        let num_blocks = capacity.div_ceil(BLOCK);
        let hist_len = num_blocks * 256;
        let hist = storage("sort histogram", hist_len, wgpu::BufferUsages::empty());
        let len = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("sort length"),
            contents: bytemuck::bytes_of(&capacity),
            // COPY_SRC: to read it back (tests).
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
        });
        let dispatch = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sort dispatch"),
            size: 12,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::INDIRECT,
            mapped_at_creation: false,
        });
        let args = bind_group(device, &self.args, &[(8, &len), (9, &dispatch)]);

        let params = |shift, scan_len| {
            let p = Params {
                shift,
                len: scan_len,
                _pad: [0; 2],
            };
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("sort params"),
                contents: bytemuck::bytes_of(&p),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            })
        };

        let passes = (0..key_bits / DIGIT_BITS)
            .map(|pass| {
                let params = params(pass * DIGIT_BITS, 0);
                // Ping-pong: even passes read the primary buffers, odd ones the temps.
                // An even number of passes leaves the result in the primary buffers.
                let (src_k, src_v, dst_k, dst_v) = if pass % 2 == 0 {
                    (&keys, &values, &keys_tmp, &values_tmp)
                } else {
                    (&keys_tmp, &values_tmp, &keys, &values)
                };
                PassBindGroups {
                    count: bind_group(
                        device,
                        &self.count,
                        &[(0, &params), (1, src_k), (2, &hist), (8, &len)],
                    ),
                    scatter: bind_group(
                        device,
                        &self.scatter,
                        &[
                            (0, &params),
                            (1, src_k),
                            (2, &hist),
                            (3, src_v),
                            (4, dst_k),
                            (5, dst_v),
                            (8, &len),
                        ],
                    ),
                }
            })
            .collect();

        // Each scan level reduces its length by SCAN_BLOCK until one block remains.
        let mut level_buffers = vec![(hist_len, hist.clone())];
        while let Some(&(level_len, _)) = level_buffers.last()
            && level_len > SCAN_BLOCK
        {
            let next_len = level_len.div_ceil(SCAN_BLOCK);
            let buffer = storage("sort scan sums", next_len, wgpu::BufferUsages::empty());
            level_buffers.push((next_len, buffer));
        }
        // The last level's single block total is never used, but needs somewhere to go.
        let discard = storage("sort scan discard", 1, wgpu::BufferUsages::empty());
        let scan_levels = level_buffers
            .iter()
            .enumerate()
            .map(|(i, (level_len, data))| {
                let params = params(0, *level_len);
                let sums = level_buffers.get(i + 1).map(|(_, b)| b);
                ScanLevel {
                    len: *level_len,
                    scan: bind_group(
                        device,
                        &self.scan,
                        &[(0, &params), (6, data), (7, sums.unwrap_or(&discard))],
                    ),
                    add_sums: sums.map(|sums| {
                        bind_group(
                            device,
                            &self.add_sums,
                            &[(0, &params), (6, data), (7, sums)],
                        )
                    }),
                }
            })
            .collect();

        SortBuffers {
            keys,
            values,
            tmp: [keys_tmp, values_tmp],
            len,
            args,
            dispatch,
            passes,
            scan_levels,
        }
    }

    /// Records the sort into `encoder`.
    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder, buffers: &SortBuffers) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("radix sort"),
            timestamp_writes: None,
        });
        // wgpu inserts the necessary barriers between dispatches in a pass.
        pass.set_pipeline(&self.args);
        pass.set_bind_group(0, &buffers.args, &[]);
        pass.dispatch_workgroups(1, 1, 1);
        for bind_groups in &buffers.passes {
            pass.set_pipeline(&self.count);
            pass.set_bind_group(0, &bind_groups.count, &[]);
            pass.dispatch_workgroups_indirect(&buffers.dispatch, 0);

            pass.set_pipeline(&self.scan);
            for level in &buffers.scan_levels {
                pass.set_bind_group(0, &level.scan, &[]);
                pass.dispatch_workgroups(level.len.div_ceil(SCAN_BLOCK), 1, 1);
            }
            pass.set_pipeline(&self.add_sums);
            for level in buffers.scan_levels.iter().rev() {
                if let Some(add_sums) = &level.add_sums {
                    pass.set_bind_group(0, add_sums, &[]);
                    pass.dispatch_workgroups(level.len.div_ceil(WORKGROUP), 1, 1);
                }
            }

            pass.set_pipeline(&self.scatter);
            pass.set_bind_group(0, &bind_groups.scatter, &[]);
            pass.dispatch_workgroups_indirect(&buffers.dispatch, 0);
        }
    }
}

fn bind_group(
    device: &wgpu::Device,
    pipeline: &wgpu::ComputePipeline,
    entries: &[(u32, &wgpu::Buffer)],
) -> wgpu::BindGroup {
    let entries: Vec<_> = entries
        .iter()
        .map(|&(binding, buffer)| wgpu::BindGroupEntry {
            binding,
            resource: buffer.as_entire_binding(),
        })
        .collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &entries,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A headless device, or `None` on machines without a usable GPU.
    /// Set `GW_TEST_FALLBACK_ADAPTER=1` to test on the software fallback adapter
    /// (WARP on Windows), which catches GPU code that only works by luck, and
    /// `WGPU_BACKEND` (e.g. `dx12`, `vulkan`) to pick a backend.
    ///
    /// Every test shares one device, made by the first to ask. Tests run in
    /// parallel, and NVIDIA's Vulkan driver sometimes deadlocks when a device
    /// is created while other threads create or use theirs (about one run in
    /// ten when each test made its own, even with creation serialized). The
    /// clones are handles to the same device.
    pub(crate) fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
        // `OnceLock` runs the setup once; threads asking meanwhile wait for it.
        static DEVICE: std::sync::OnceLock<Option<(wgpu::Device, wgpu::Queue)>> =
            std::sync::OnceLock::new();
        DEVICE.get_or_init(create_device).clone()
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "this is the test device the others share"
    )]
    fn create_device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let options = wgpu::RequestAdapterOptions {
            force_fallback_adapter: std::env::var_os("GW_TEST_FALLBACK_ADAPTER").is_some(),
            ..Default::default()
        };
        let adapter = pollster::block_on(instance.request_adapter(&options)).ok()?;
        let info = adapter.get_info();
        eprintln!("test adapter: {} ({:?})", info.name, info.backend);
        // What the app asks for too: optional features where the adapter
        // has them, and its full buffer sizes (real scenes in ignored tests).
        let available = adapter.limits();
        let descriptor = wgpu::DeviceDescriptor {
            required_features: adapter.features()
                & (wgpu::Features::FLOAT32_BLENDABLE | wgpu::Features::PRIMITIVE_INDEX),
            required_limits: wgpu::Limits {
                max_buffer_size: available.max_buffer_size,
                max_storage_buffer_binding_size: available.max_storage_buffer_binding_size,
                ..Default::default()
            },
            ..Default::default()
        };
        pollster::block_on(adapter.request_device(&descriptor)).ok()
    }

    pub(crate) fn read_u32s(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        buffer: &wgpu::Buffer,
        len: usize,
    ) -> Vec<u32> {
        let size = (len.max(1) * 4) as u64;
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(buffer, 0, &staging, 0, size);
        queue.submit([encoder.finish()]);
        staging.map_async(wgpu::MapMode::Read, .., |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let view = staging.get_mapped_range(..).unwrap();
        bytemuck::cast_slice(&view)[..len].to_vec()
    }

    /// Small xorshift PRNG so the test needs no extra dependency.
    fn random_keys(len: usize, mask: u32, mut seed: u32) -> Vec<u32> {
        (0..len)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed & mask
            })
            .collect()
    }

    #[test]
    fn matches_cpu_stable_sort() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let sorter = RadixSorter::new(&device);
        // Sizes around block boundaries, and enough to need two scan levels.
        // The narrow masks create many duplicate keys, which checks stability.
        // 16-bit sorts take two passes instead of four.
        for (len, mask, key_bits) in [
            (1, u32::MAX, 32),
            (1000, u32::MAX, 32),
            (2048, 0xff, 32),
            (2049, u32::MAX, 32),
            (300_000, 0xffff, 32),
            (1_100_000, u32::MAX, 32),
            (2049, 0xffff, 16),
            (1_100_000, 0xfff, 16),
        ] {
            let keys = random_keys(len, mask, 0x9e37_79b9 ^ len as u32);
            let values: Vec<u32> = (0..len as u32).collect();
            let buffers =
                sorter.create_buffers(&device, len as u32, key_bits, wgpu::BufferUsages::empty());
            queue.write_buffer(&buffers.keys, 0, bytemuck::cast_slice(&keys));
            queue.write_buffer(&buffers.values, 0, bytemuck::cast_slice(&values));
            let mut encoder = device.create_command_encoder(&Default::default());
            sorter.encode(&mut encoder, &buffers);
            queue.submit([encoder.finish()]);

            let mut expected: Vec<(u32, u32)> = keys.iter().copied().zip(values).collect();
            expected.sort_by_key(|&(k, _)| k); // `sort_by_key` is stable.
            let gpu_keys = read_u32s(&device, &queue, &buffers.keys, len);
            let gpu_values = read_u32s(&device, &queue, &buffers.values, len);
            let got: Vec<(u32, u32)> = gpu_keys.into_iter().zip(gpu_values).collect();
            assert!(
                got == expected,
                "GPU sort mismatch for len {len}, {key_bits} bits"
            );
        }
    }

    #[test]
    fn sorts_only_the_first_len_pairs() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let sorter = RadixSorter::new(&device);
        let capacity = 10_000;
        let buffers = sorter.create_buffers(&device, capacity, 32, wgpu::BufferUsages::empty());
        // Shrink, then grow back a little: the params must follow both ways.
        for len in [3000usize, 7000] {
            buffers.set_len(&queue, len as u32);
            // Small keys past `len` would sort first if they were included.
            let mut keys = random_keys(capacity as usize, u32::MAX, 7 + len as u32);
            keys[len..].fill(0);
            let values: Vec<u32> = (0..capacity).collect();
            queue.write_buffer(&buffers.keys, 0, bytemuck::cast_slice(&keys));
            queue.write_buffer(&buffers.values, 0, bytemuck::cast_slice(&values));
            let mut encoder = device.create_command_encoder(&Default::default());
            sorter.encode(&mut encoder, &buffers);
            queue.submit([encoder.finish()]);

            let mut expected: Vec<u32> = (0..len as u32).collect();
            expected.sort_by_key(|&i| keys[i as usize]);
            let got = read_u32s(&device, &queue, &buffers.values, len);
            assert!(got == expected, "GPU sort mismatch for len {len}");
        }
    }
}
