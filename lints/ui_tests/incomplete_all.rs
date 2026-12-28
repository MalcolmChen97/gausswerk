//! Lists of all kinds, whole and not.

#[derive(Clone, Copy)]
enum Whole {
    One,
    Other(u32),
    Named { size: u32 },
}

impl Whole {
    const ALL: [Self; 3] = [Whole::One, Self::Other(1), Self::Named { size: 2 }];
}

enum Partial {
    One,
    Other,
    Third,
}

impl Partial {
    const ALL: [Self; 1] = [Self::Other];
}

#[derive(Clone, Copy)]
struct Flags(u32);

impl Flags {
    const NONE: Self = Self(0);
    const LEFT: Self = Self(1);
    const RIGHT: Self = Self(1 << 1);
    const BOTH: Self = Self(3);
    const ALL: [Self; 1] = [Self::LEFT];
}

struct Joined(Flags);

// Has no kinds of its own to leave out.
impl Joined {
    const ALL: [Self; 2] = [Self(Flags::LEFT), Self(Flags::RIGHT)];
}

struct State(u32);

impl State {
    const SELECTED: Self = Self(1);
    const HIDDEN: Self = Self(2);
    const ALL: Self = Self::SELECTED.union(Self::HIDDEN);

    const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

enum Excused {
    Listed,
    Left,
}

impl Excused {
    #[expect(incomplete_all, reason = "a test of exceptions")]
    const ALL: [Self; 1] = [Self::Listed];
}

fn main() {}
