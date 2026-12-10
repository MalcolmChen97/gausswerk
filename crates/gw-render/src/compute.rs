//! What the GPU passes share: splitting a dispatch past the per-dimension
//! limit, the largest buffer a shader can bind, and bind-group entries of
//! whole buffers.

/// Splits a 1D workgroup count into 2D to respect the 65535-per-dimension
/// limit: shaders take their index as `x + y × 65535` workgroups.
pub(crate) fn dispatch_size(groups: u32) -> (u32, u32) {
    let x = groups.clamp(1, 65535);
    (x, groups.div_ceil(x))
}

/// The largest storage buffer `device` can bind, in bytes.
pub(crate) fn max_binding_bytes(device: &wgpu::Device) -> u64 {
    let limits = device.limits();
    limits
        .max_storage_buffer_binding_size
        .min(limits.max_buffer_size)
}

/// The bind-group entry binding all of `buffer` at `binding`.
// A `fn` rather than a closure where it's used: its signature ties the
// entry's lifetime to the buffer's, which a closure's can't spell out.
pub(crate) fn buffer_entry(binding: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: buffer.as_entire_binding(),
    }
}

/// Entries binding all of each buffer at its binding.
pub(crate) fn buffer_entries<'a>(
    list: &[(u32, &'a wgpu::Buffer)],
) -> Vec<wgpu::BindGroupEntry<'a>> {
    list.iter()
        .map(|&(binding, buffer)| buffer_entry(binding, buffer))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dispatch_past_the_limit_goes_on_in_y() {
        assert_eq!(dispatch_size(1), (1, 1));
        assert_eq!(dispatch_size(65535), (65535, 1));
        assert_eq!(dispatch_size(65536), (65535, 2));
        assert_eq!(dispatch_size(0), (1, 0));
    }
}
