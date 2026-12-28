//! Taint marks: written on log entries in 0.6.0, enforced later. The bit
//! values are Plan 1A's frozen `h7_kernel::taint` constants: never
//! renumbered, never reused.

use std::ops::{BitOr, BitOrAssign};

/// Where content came from, as bits. The log entry's `taint` field holds
/// [`Taint::bits`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Taint(pub u32);

impl Taint {
    pub const NONE: Taint = Taint(0);
    pub const WEB: Taint = Taint(1);
    pub const OUTSIDE_WORKSPACE: Taint = Taint(1 << 1);
    pub const OTHER_AGENT: Taint = Taint(1 << 2);
    pub const PLUGIN: Taint = Taint(1 << 3);

    pub fn bits(self) -> u32 {
        self.0
    }

    pub fn contains(self, other: Taint) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn is_clean(self) -> bool {
        self.0 == 0
    }
}

impl BitOr for Taint {
    type Output = Taint;
    fn bitor(self, rhs: Taint) -> Taint {
        Taint(self.0 | rhs.0)
    }
}

impl BitOrAssign for Taint {
    fn bitor_assign(&mut self, rhs: Taint) {
        self.0 |= rhs.0;
    }
}
