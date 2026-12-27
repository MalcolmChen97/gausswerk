//! What GPU tests share: the one device of a test binary, reading a buffer
//! back while waiting for it, and every shader through DX12's compiler.

#[cfg(windows)]
pub mod fxc;

/// A headless device, or `None` on machines without a usable GPU.
/// Set `GW_TEST_FALLBACK_ADAPTER=1` to test on the software fallback adapter
/// (WARP on Windows), which catches GPU code that only works by luck, and
/// `WGPU_BACKEND` (e.g. `dx12`, `vulkan`) to pick a backend.
///
/// Every test shares one device, made by the first to ask. Tests run in
/// parallel, and NVIDIA's Vulkan driver sometimes deadlocks when a device
/// is created while other threads create or use theirs, even with
/// creation serialized. The clones are handles to the same device.
pub fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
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

pub fn read_u32s(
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
