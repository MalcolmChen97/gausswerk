//! Per-splat editor state, kept separate from the splat data itself.

use std::ops::BitOr;

/// Bit flags for one splat, as in SuperSplat. Deletion is only a flag until
/// export, which keeps delete (and its undo) cheap.
///
/// `#[repr(transparent)]` guarantees the same memory layout as a bare `u8`, so a
/// `&[SplatState]` can be uploaded to the GPU as bytes without copying. The
/// byte itself is private: flags are named with [`StateFlags`]
/// (`SplatState::HIDDEN`), so a stray number can't pass for one.
#[repr(transparent)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SplatState(u8);

/// One or more of [`SplatState`]'s flags, such as `SplatState::HIDDEN` or
/// `SplatState::HIDDEN | SplatState::DELETED`.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Hash)]
pub struct StateFlags(u8);

impl StateFlags {
    /// No flag.
    pub const NONE: Self = Self(0);

    /// These flags and `other`'s. The same as `self | other`, but usable in
    /// a `const` (trait methods like `BitOr::bitor` aren't `const fn`s).
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// The flags' bits, as stored in project files and on the GPU.
    pub const fn bits(self) -> u8 {
        self.0
    }
}

impl BitOr for StateFlags {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        self.union(other)
    }
}

impl SplatState {
    pub const SELECTED: StateFlags = StateFlags(1);
    pub const HIDDEN: StateFlags = StateFlags(2);
    pub const LOCKED: StateFlags = StateFlags(4);
    pub const DELETED: StateFlags = StateFlags(8);
    /// Every flag there is.
    pub const ALL: StateFlags = Self::SELECTED
        .union(Self::HIDDEN)
        .union(Self::LOCKED)
        .union(Self::DELETED);

    /// A state with exactly `flags` set.
    pub const fn new(flags: StateFlags) -> Self {
        Self(flags.0)
    }

    /// The state stored as `bits` (in a project file, say). Bits that are
    /// no flag are dropped.
    pub const fn from_bits(bits: u8) -> Self {
        Self(bits & Self::ALL.0)
    }

    /// The state's bits, as stored in project files and on the GPU.
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Whether any of `flags` is set.
    pub fn has(self, flags: StateFlags) -> bool {
        self.0 & flags.0 != 0
    }

    pub fn is_selected(self) -> bool {
        self.has(Self::SELECTED)
    }

    pub fn is_hidden(self) -> bool {
        self.has(Self::HIDDEN)
    }

    pub fn is_locked(self) -> bool {
        self.has(Self::LOCKED)
    }

    pub fn is_deleted(self) -> bool {
        self.has(Self::DELETED)
    }

    /// Whether selection tools may change this splat's selection.
    pub fn is_selectable(self) -> bool {
        !self.has(Self::HIDDEN | Self::LOCKED | Self::DELETED)
    }

    /// Sets `flags` (`on`) or clears them.
    pub fn set(&mut self, flags: StateFlags, on: bool) {
        if on {
            self.0 |= flags.0;
        } else {
            self.0 &= !flags.0;
        }
    }

    /// Flips `flags`.
    pub fn toggle(&mut self, flags: StateFlags) {
        self.0 ^= flags.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_combine_and_stray_bits_drop() {
        let mut s = SplatState::new(SplatState::HIDDEN | SplatState::SELECTED);
        assert!(s.is_hidden() && s.is_selected() && !s.is_locked());
        s.set(SplatState::HIDDEN, false);
        s.toggle(SplatState::LOCKED);
        assert_eq!(
            s,
            SplatState::new(SplatState::SELECTED | SplatState::LOCKED)
        );
        assert_eq!(SplatState::from_bits(0xF2).bits(), 2);
    }
}
