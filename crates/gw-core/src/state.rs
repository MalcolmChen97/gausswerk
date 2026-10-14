//! Per-splat editor state, kept separate from the splat data itself.

/// Bit flags for one splat, as in SuperSplat. Deletion is only a flag until
/// export, which keeps delete (and its undo) cheap.
///
/// `#[repr(transparent)]` guarantees the same memory layout as a bare `u8`, so a
/// `&[SplatState]` can be uploaded to the GPU as bytes without copying.
#[repr(transparent)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SplatState(pub u8);

impl SplatState {
    pub const SELECTED: u8 = 1;
    pub const HIDDEN: u8 = 2;
    pub const LOCKED: u8 = 4;
    pub const DELETED: u8 = 8;

    pub fn is_selected(self) -> bool {
        self.0 & Self::SELECTED != 0
    }

    pub fn is_deleted(self) -> bool {
        self.0 & Self::DELETED != 0
    }

    /// Whether selection tools may change this splat's selection.
    pub fn is_selectable(self) -> bool {
        self.0 & (Self::HIDDEN | Self::LOCKED | Self::DELETED) == 0
    }

    pub fn set(&mut self, flag: u8, on: bool) {
        if on {
            self.0 |= flag;
        } else {
            self.0 &= !flag;
        }
    }
}
