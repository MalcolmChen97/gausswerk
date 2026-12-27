//! A cloud's SH coefficients on the GPU, in as many buffers as it takes to
//! keep each within what a shader can bind.
//!
//! The coefficients are the biggest thing kept per splat (96 bytes at SH
//! degree 3), so they reach that limit at a third of the splats the next
//! buffer does. A second binding isn't an option: `cs_project` binds as many
//! storage buffers as WebGPU guarantees. So a pass that reads them is
//! dispatched once per part, each time with that part bound and a uniform
//! (`sh_part` in the shaders) saying which splats it holds; everything else
//! is bound whole, and a splat's index is the same in every part. A scene
//! that fits has one part, and its passes one dispatch.

use std::ops::Range;

use gw_gpu::compute::dispatch_size;
use wgpu::util::DeviceExt as _;

use super::storage_buffer;

/// A part holds a multiple of this many splats: a workgroup's, which are then
/// all in one, as are those of a word of hits.
const UNIT: u32 = 256;

/// How a cloud's splats are divided over the parts of its SH.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ShSplit {
    /// Splats in each part but the last, which may have fewer.
    per_part: u32,
}

impl ShSplit {
    /// Parts of at most `max_bytes` each (but at least [`UNIT`] splats),
    /// for splats of `words` u32 words of SH.
    fn new(words: u32, max_bytes: u64) -> Self {
        let fits = max_bytes / (u64::from(words) * 4);
        let fits = u32::try_from(fits).unwrap_or(u32::MAX);
        Self {
            per_part: (fits / UNIT * UNIT).max(UNIT),
        }
    }

    /// The workgroups (x, y) of 256 splats to dispatch with each part bound,
    /// in the parts' order, for a pass over `count` splats. Parts past
    /// them get none.
    pub(crate) fn dispatches(self, count: u32) -> impl Iterator<Item = (u32, u32)> {
        (0..count)
            .step_by(self.per_part as usize)
            .map(move |first| dispatch_size((count - first).min(self.per_part).div_ceil(256)))
    }
}

/// One buffer of a cloud's SH.
pub(crate) struct ShPart {
    pub(crate) sh: wgpu::Buffer,
    /// `sh_part` in the shaders: the first splat in `sh`, and the first
    /// after it (`u32::MAX` in the last part).
    pub(crate) span: wgpu::Buffer,
    /// The splats `sh` has room for.
    splats: Range<u32>,
}

impl ShPart {
    /// The first splat after those `sh` has room for.
    pub(super) fn end(&self) -> u32 {
        self.splats.end
    }
}

/// A cloud's SH.
pub(crate) struct ShParts {
    /// At least one.
    parts: Vec<ShPart>,
    split: ShSplit,
    words: u32,
}

impl ShParts {
    /// Room for `capacity` splats of `words` u32 words each, in parts of at
    /// most `max_bytes`.
    pub(crate) fn new(device: &wgpu::Device, capacity: u32, words: u32, max_bytes: u64) -> Self {
        let split = ShSplit::new(words, max_bytes);
        let parts = (0..capacity.max(1))
            .step_by(split.per_part as usize)
            .map(|first| {
                let splats = first..first.saturating_add(split.per_part).min(capacity);
                let bytes = splats.len() as u64 * u64::from(words) * 4;
                let end = if splats.end < capacity {
                    splats.end
                } else {
                    u32::MAX
                };
                let span = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("splat SH part"),
                    contents: bytemuck::cast_slice(&[first, end, 0, 0]),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
                ShPart {
                    sh: storage_buffer(device, "splat SH", bytes),
                    span,
                    splats,
                }
            })
            .collect();
        Self {
            parts,
            split,
            words,
        }
    }

    pub(crate) fn split(&self) -> ShSplit {
        self.split
    }

    pub(crate) fn parts(&self) -> &[ShPart] {
        &self.parts
    }

    /// The part bound for passes whose shader has the SH among its bindings
    /// but doesn't read them.
    pub(super) fn any(&self) -> &ShPart {
        &self.parts[0]
    }

    /// Where splats `range` are: for each part they're in, those of them in
    /// it, its buffer and the byte the first of them starts at.
    pub(super) fn pieces(
        &self,
        range: Range<usize>,
    ) -> impl Iterator<Item = (Range<usize>, &wgpu::Buffer, u64)> {
        let bytes = u64::from(self.words) * 4;
        self.parts.iter().filter_map(move |part| {
            let splats = part.splats.start as usize..part.splats.end as usize;
            let piece = range.start.max(splats.start)..range.end.min(splats.end);
            let at = piece.start.saturating_sub(splats.start) as u64 * bytes;
            (!piece.is_empty()).then_some((piece, &part.sh, at))
        })
    }

    /// Records copying the first `count` splats' SH to `to`, whose splats
    /// have as many words and are divided the same way.
    pub(super) fn copy_to(&self, encoder: &mut wgpu::CommandEncoder, to: &Self, count: u32) {
        assert_eq!((self.split, self.words), (to.split, to.words), "SH layout");
        for (from, to) in self.parts.iter().zip(&to.parts) {
            let splats = count.min(from.splats.end).saturating_sub(from.splats.start);
            if splats > 0 {
                let bytes = u64::from(splats) * u64::from(self.words) * 4;
                encoder.copy_buffer_to_buffer(&from.sh, 0, &to.sh, 0, bytes);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_hold_whole_units() {
        // 96 bytes a splat: 2 GiB holds 22.4 million.
        let split = ShSplit::new(24, 1 << 31);
        assert_eq!(split.per_part % UNIT, 0);
        assert!((22_000_000..22_400_000).contains(&split.per_part));
        // Never less than a unit, however small the limit.
        assert_eq!(ShSplit::new(24, 1).per_part, UNIT);
    }

    #[test]
    fn dispatches_cover_the_splats_there_are() {
        let split = ShSplit { per_part: UNIT };
        let groups = |count| split.dispatches(count).collect::<Vec<_>>();
        assert_eq!(groups(0), []);
        assert_eq!(groups(1), [(1, 1)]);
        assert_eq!(groups(UNIT), [(1, 1)]);
        assert_eq!(groups(2 * UNIT + 1), [(1, 1), (1, 1), (1, 1)]);
        // Past the limit of a dispatch's row.
        let split = ShSplit::new(24, 1 << 31);
        let parts: Vec<_> = split.dispatches(30_000_000).collect();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].0, 65535);
        assert!(parts[0].1 > 1);
    }
}
