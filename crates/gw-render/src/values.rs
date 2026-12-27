//! Per-splat values worked out by a plugin's shader
//! ([`gw_core::ShaderValues`]) and read back: the output buffer and its
//! readback live only while a request is out, so they cost nothing between
//! requests (4 bytes per splat each while one is).

use gw_gpu::readback::Readback;

/// A request being worked out or read back.
pub(crate) struct SplatValues {
    output: wgpu::Buffer,
    readback: Readback,
    /// Answered at the next poll without the GPU: no splats (`Ok`), or a
    /// shader that didn't compile (`Err`).
    answer: Option<Result<Vec<f32>, String>>,
}

impl SplatValues {
    /// The buffers for `count` splats.
    pub(crate) fn new(device: &wgpu::Device, count: u32) -> Self {
        let bytes = u64::from(count.max(1)) * 4;
        let output = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("splat values"),
            size: bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        Self {
            output,
            readback: Readback::new(device, "splat values readback", bytes),
            answer: None,
        }
    }

    /// Answered without the GPU.
    pub(crate) fn answered(device: &wgpu::Device, answer: Result<Vec<f32>, String>) -> Self {
        Self {
            answer: Some(answer),
            ..Self::new(device, 0)
        }
    }

    pub(crate) fn output(&self) -> &wgpu::Buffer {
        &self.output
    }

    /// Records copying the output for readback.
    pub(crate) fn copy(&mut self, encoder: &mut wgpu::CommandEncoder) {
        self.readback.copy(encoder, &self.output);
    }

    /// Starts mapping the copy if last frame made it.
    pub(crate) fn start_readback(&mut self) {
        self.readback.start();
    }

    /// The values, once read back: one per splat.
    pub(crate) fn poll(
        &mut self,
        device: &wgpu::Device,
        count: u32,
    ) -> Option<Result<Vec<f32>, String>> {
        if let Some(answer) = self.answer.take() {
            return Some(answer);
        }
        let bytes = self.readback.poll(device)?;
        let mut values: Vec<f32> = bytemuck::pod_collect_to_vec(&bytes);
        values.truncate(count as usize);
        Some(Ok(values))
    }
}
