//! TUI snapshots. The TUI writes each scene's frame as a `.snap` grid of
//! cells (see [`grid`]); this crate compares two sets of them cell by cell
//! ([`diff`]) and draws grids, and the regions that changed, as PNG
//! pictures ([`render`]). Comparing cells, not pixels, means font and
//! anti-aliasing noise never shows as a change, and a picture changes
//! only when its grid does.

pub mod diff;
pub mod grid;
pub mod render;
pub mod report;
