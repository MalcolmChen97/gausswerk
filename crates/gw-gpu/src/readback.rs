//! Reading a GPU buffer back without stalling: a copy is recorded in one
//! frame, mapped once that frame has been submitted, and polled until ready.

use std::ops::RangeBounds;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

const MAP_PENDING: u8 = 0;
const MAP_OK: u8 = 1;
const MAP_FAILED: u8 = 2;

/// A buffer's mapping for reading, requested and not yet known to be done.
pub struct Mapping(Arc<AtomicU8>);

impl Mapping {
    /// Requests mapping `range` of `buffer` for reading. Its copies must
    /// have been submitted.
    pub fn read(buffer: &wgpu::Buffer, range: impl RangeBounds<wgpu::BufferAddress>) -> Self {
        let status = Arc::new(AtomicU8::new(MAP_PENDING));
        // The callback may run on another thread (natively), so it gets its
        // own reference-counted handle to the status.
        let callback_status = Arc::clone(&status);
        buffer.map_async(wgpu::MapMode::Read, range, move |result| {
            let value = if result.is_ok() { MAP_OK } else { MAP_FAILED };
            callback_status.store(value, Ordering::Release);
        });
        Self(status)
    }

    /// Whether the mapping succeeded, `None` while it's under way.
    pub fn poll(&self, device: &wgpu::Device) -> Option<bool> {
        // Natively, mapping callbacks only run when the device is polled. On
        // the web this does nothing and the browser runs them between frames.
        let _ = device.poll(wgpu::PollType::Poll);
        match self.0.load(Ordering::Acquire) {
            MAP_PENDING => None,
            status => Some(status == MAP_OK),
        }
    }

    /// Whether the mapping succeeded, waiting for the GPU. Not on the web's
    /// UI thread, which can't wait.
    pub fn wait(&self, device: &wgpu::Device) -> Result<bool, String> {
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| e.to_string())?;
        Ok(self.0.load(Ordering::Acquire) == MAP_OK)
    }
}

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
    /// Mapping requested.
    Mapping(Mapping),
}

/// A staging buffer and where its readback is.
pub struct Readback {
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

    /// Records copying `size` bytes of `src` from `from` to `to` in the
    /// staging buffer: a readback of several parts calls it for each.
    pub fn copy_part(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        src: &wgpu::Buffer,
        from: u64,
        to: u64,
        size: u64,
    ) {
        encoder.copy_buffer_to_buffer(src, from, &self.staging, to, size);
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
        size: [u32; 2],
        bytes_per_texel: u32,
    ) {
        self.copy_texture_area(encoder, texture, [0, 0], size, bytes_per_texel);
    }

    /// [`Self::copy_texture_rows`] of the `width` × `height` texels from
    /// `[x, y]` on.
    pub fn copy_texture_area(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        [x, y]: [u32; 2],
        [width, height]: [u32; 2],
        bytes_per_texel: u32,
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
        self.state = State::Mapping(Mapping::read(&self.staging, ..));
    }

    /// The buffer's contents, once they have been read back.
    pub fn poll(&mut self, device: &wgpu::Device) -> Option<Vec<u8>> {
        let State::Mapping(mapping) = &self.state else {
            return None;
        };
        if !mapping.poll(device)? {
            log::error!("{} failed", self.label);
            self.state = State::Idle;
            return None;
        }
        let bytes = {
            let view = self.staging.get_mapped_range(..).ok()?;
            view.to_vec()
        };
        self.staging.unmap();
        self.state = State::Idle;
        Some(bytes)
    }
}
