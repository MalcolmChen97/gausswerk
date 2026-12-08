//! Reading a GPU buffer back without stalling: a copy is recorded in one
//! frame, mapped once that frame has been submitted, and polled until ready.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

const MAP_PENDING: u8 = 0;
const MAP_OK: u8 = 1;
const MAP_FAILED: u8 = 2;

/// The bytes from one row's start to the next's in a texture copied to a
/// buffer: `width` texels of `bytes_per_texel`, rounded up to the multiple
/// of 256 bytes copies need.
pub fn padded_row(width: u32, bytes_per_texel: u32) -> u32 {
    (width * bytes_per_texel).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
}

/// Where the readback is.
enum State {
    Idle,
    /// The copy into `staging` was recorded; map it once that frame is submitted.
    Copied,
    /// Mapping requested; the shared byte becomes `MAP_OK` or `MAP_FAILED`.
    Mapping(Arc<AtomicU8>),
}

/// A staging buffer and where its readback is.
pub(crate) struct Readback {
    staging: wgpu::Buffer,
    state: State,
    label: &'static str,
}

impl Readback {
    pub fn new(device: &wgpu::Device, label: &'static str, size: u64) -> Self {
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            staging,
            state: State::Idle,
            label,
        }
    }

    /// Whether a readback is in progress.
    pub fn busy(&self) -> bool {
        !matches!(self.state, State::Idle)
    }

    /// Records copying `src` (at least as large as the staging buffer).
    pub fn copy(&mut self, encoder: &mut wgpu::CommandEncoder, src: &wgpu::Buffer) {
        encoder.copy_buffer_to_buffer(src, 0, &self.staging, 0, self.staging.size());
        self.state = State::Copied;
    }

    /// Records copying one 4-byte texel of `texture` at `[x, y]` (mip 0) to
    /// the start of the staging buffer.
    pub fn copy_texel(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        [x, y]: [u32; 2],
    ) {
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &self.staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: None,
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        self.state = State::Copied;
    }

    /// Records copying the top-left `width` × `height` texels of `texture`
    /// (mip 0, layer 0; `bytes_per_texel` each, rows a multiple of 256
    /// bytes) to the staging buffer, rows packed.
    pub fn copy_texture_corner(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        [width, height]: [u32; 2],
        bytes_per_texel: u32,
    ) {
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &self.staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(width * bytes_per_texel),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.state = State::Copied;
    }

    /// Records copying the top-left `width` × `height` texels of `texture`
    /// (mip 0, layer 0; `bytes_per_texel` each) to the staging buffer, each
    /// row starting [`padded_row`] bytes after the last.
    pub fn copy_texture_rows(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        [width, height]: [u32; 2],
        bytes_per_texel: u32,
    ) {
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &self.staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row(width, bytes_per_texel)),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.state = State::Copied;
    }

    /// Starts mapping the staging buffer if last frame copied into it. Must run
    /// after that frame's commands were submitted, hence one frame later.
    pub fn start(&mut self) {
        if !matches!(self.state, State::Copied) {
            return;
        }
        let status = Arc::new(AtomicU8::new(MAP_PENDING));
        // The callback may run on another thread (natively), so it gets its
        // own reference-counted handle to the status.
        let callback_status = Arc::clone(&status);
        self.staging
            .map_async(wgpu::MapMode::Read, .., move |result| {
                let value = if result.is_ok() { MAP_OK } else { MAP_FAILED };
                callback_status.store(value, Ordering::Release);
            });
        self.state = State::Mapping(status);
    }

    /// The buffer's contents, once they have been read back.
    pub fn poll(&mut self, device: &wgpu::Device) -> Option<Vec<u8>> {
        let State::Mapping(status) = &self.state else {
            return None;
        };
        // Natively, mapping callbacks only run when the device is polled. On the
        // web this does nothing and the browser runs them.
        let _ = device.poll(wgpu::PollType::Poll);
        match status.load(Ordering::Acquire) {
            MAP_PENDING => None,
            MAP_OK => {
                let bytes = {
                    let view = self.staging.get_mapped_range(..).ok()?;
                    view.to_vec()
                };
                self.staging.unmap();
                self.state = State::Idle;
                Some(bytes)
            }
            _ => {
                log::error!("{} failed", self.label);
                self.state = State::Idle;
                None
            }
        }
    }
}
