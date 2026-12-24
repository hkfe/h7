//! H7's health as the windows show it: a full disk (H7 cannot save its
//! files) and low memory, in the status line while they last, and a
//! notice when the disk fills and when it has room again.

use h7_protocol::{ServerMessage, Span, Style, UiPiece};

/// The status line segment's key: it sorts after the plugins' own, so
/// it is the last to go when the line is short.
pub const KEY: &str = "~h7.health";

/// What the windows were last told.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Told {
    pub disk_full: bool,
    pub memory_low: bool,
}

impl Told {
    /// The status line segment saying so; an empty one (which removes it)
    /// when all is well.
    pub fn status(self) -> ServerMessage {
        let mut words = Vec::new();
        if self.disk_full {
            words.push("disk full: not saving");
        }
        if self.memory_low {
            words.push("memory low");
        }
        let text = words.join(" · ");
        let spans = (!text.is_empty()).then(|| {
            vec![Span {
                text: format!("! {text}"),
                style: Some(Style {
                    fg: Some("err".into()),
                    ..Style::default()
                }),
            }]
        });
        ServerMessage::Ui {
            ui_id: h7_lua::next_ui_id(),
            session_id: None,
            piece: UiPiece::Status {
                key: KEY.into(),
                text: spans
                    .as_ref()
                    .map(|s| s[0].text.clone())
                    .unwrap_or_default(),
                style: None,
                spans,
                slot: None,
            },
        }
    }

    /// Whether all is well: nothing to show.
    pub fn well(self) -> bool {
        self == Told::default()
    }
}

/// The notice every window gets when the disk becomes full, or has room
/// again.
pub fn disk_notice(full: bool) -> ServerMessage {
    let level = if full {
        h7_protocol::Level::Warn
    } else {
        h7_protocol::Level::Info
    };
    ServerMessage::Ui {
        ui_id: h7_lua::next_ui_id(),
        session_id: None,
        piece: UiPiece::Notice {
            text: disk_text(full).into(),
            level,
        },
    }
}

/// What H7 says when the disk becomes full, or has room again.
pub fn disk_text(full: bool) -> &'static str {
    if full {
        "The disk is full: H7 cannot save its files. Threads, chat names, \
         settings and plugin data stay in memory and are saved once there \
         is room."
    } else {
        "The disk has room again: H7 saves its files."
    }
}

/// What H7 says when `what`, kept in memory for lack of room, was
/// dropped because `file` changed on disk meanwhile.
pub fn dropped_text(file: &str, what: &str) -> String {
    format!(
        "{file} changed on disk while H7 waited for room to save it: \
         what H7 kept in memory ({what}) was dropped, and the file as it is now \
         holds. Make the change again if you still want it."
    )
}

/// What H7 says when memory runs low, or no longer does.
pub fn memory_text(low: bool) -> &'static str {
    if low {
        "Memory is low: less than a tenth of it is free."
    } else {
        "Memory is no longer low."
    }
}

/// The disk changes (`true`: it became full) the windows have not heard,
/// given what they were last told: each one that differs, in order.
pub fn news(told: bool, changes: &[bool]) -> Vec<bool> {
    let mut now = told;
    let mut news = Vec::new();
    for &full in changes {
        if full != now {
            news.push(full);
            now = full;
        }
    }
    news
}

/// Whether memory is low now, given whether it `was` (see [`low`]).
/// `None` where it cannot be known. A test build (testkit, or any debug
/// build, as the tests run) takes `H7_TEST_MEMORY` (`low` or `normal`)
/// instead, so a busy host adds no status line to a test.
pub fn memory_low(was: bool) -> Option<bool> {
    if (h7_core::testkit::ON || cfg!(debug_assertions))
        && let Ok(said) = std::env::var("H7_TEST_MEMORY")
    {
        return Some(said == "low");
    }
    let (available, total) = memory()?;
    Some(low(available, total, was))
}

/// Memory becomes low under a tenth free, and is low no longer only
/// over [`CLEAR_PERCENT`] free: near the line, it does not flip back and
/// forth at each look.
fn low(available: u64, total: u64, was: bool) -> bool {
    let free = u128::from(available) * 100;
    let total = u128::from(total);
    if total == 0 {
        return false;
    }
    if was {
        free <= total * CLEAR_PERCENT
    } else {
        free < total * LOW_PERCENT
    }
}

/// Under this much free, in percent, memory is low.
const LOW_PERCENT: u128 = 10;
/// Low memory is low no longer once over this much is free, in percent.
const CLEAR_PERCENT: u128 = 15;

/// Memory free and in all, in bytes.
#[cfg(target_os = "linux")]
fn memory() -> Option<(u64, u64)> {
    meminfo(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

/// `MemAvailable` and `MemTotal` from `/proc/meminfo`'s text.
#[cfg(any(target_os = "linux", test))]
fn meminfo(text: &str) -> Option<(u64, u64)> {
    let field = |name: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))
            .and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok())
            .map(|kb| kb * 1024)
    };
    Some((field("MemAvailable")?, field("MemTotal")?))
}

#[cfg(windows)]
fn memory() -> Option<(u64, u64)> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: a zeroed MEMORYSTATUSEX is valid; its length is set as the
    // call requires, and the call only writes into it.
    unsafe {
        let mut status: MEMORYSTATUSEX = std::mem::zeroed();
        status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut status) == 0 {
            return None;
        }
        Some((status.ullAvailPhys, status.ullTotalPhys))
    }
}

/// macOS says how much of memory is free, in percent, as
/// `kern.memorystatus_level`: what its own memory-pressure gauge reads.
#[cfg(target_os = "macos")]
fn memory() -> Option<(u64, u64)> {
    let mut level: libc::c_int = 0;
    let mut size = std::mem::size_of::<libc::c_int>();
    // SAFETY: the name is NUL-terminated, and the call writes at most
    // `size` bytes into `level`, which is that big.
    let failed = unsafe {
        libc::sysctlbyname(
            c"kern.memorystatus_level".as_ptr(),
            (&raw mut level).cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    percent_free(failed == 0, level)
}

/// A percentage of memory free as (available, total).
#[cfg(any(target_os = "macos", test))]
fn percent_free(read: bool, level: i32) -> Option<(u64, u64)> {
    let level = u64::try_from(level).ok().filter(|l| read && *l <= 100)?;
    Some((level, 100))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn memory() -> Option<(u64, u64)> {
    None
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn status_text(told: Told) -> String {
        let ServerMessage::Ui {
            piece: UiPiece::Status { text, key, .. },
            ..
        } = told.status()
        else {
            panic!("not a status");
        };
        assert_eq!(key, KEY);
        text
    }

    #[test]
    fn the_status_line_says_what_is_wrong_and_nothing_when_all_is_well() {
        assert_eq!(status_text(Told::default()), "");
        let full = Told {
            disk_full: true,
            memory_low: false,
        };
        assert_eq!(status_text(full), "! disk full: not saving");
        let both = Told {
            disk_full: true,
            memory_low: true,
        };
        assert_eq!(status_text(both), "! disk full: not saving · memory low");
        assert!(Told::default().well());
        assert!(!both.well());
    }

    #[test]
    fn each_change_the_windows_have_not_heard_is_news_in_order() {
        // A write that failed and then got through before anyone was
        // told: both, in order.
        assert_eq!(news(false, &[true, false]), [true, false]);
        // Already told the disk is full: only the room.
        assert_eq!(news(true, &[true, false]), [false]);
        assert_eq!(news(true, &[true]), Vec::<bool>::new());
        assert_eq!(news(false, &[]), Vec::<bool>::new());
    }

    #[test]
    fn memory_is_low_under_a_tenth_free() {
        assert!(low(9, 100, false));
        assert!(!low(10, 100, false));
        assert!(!low(0, 0, false));
        assert!(!low(0, 0, true));
        let text = "MemTotal:       16000000 kB\nMemFree:  100 kB\nMemAvailable:    1000000 kB\n";
        let (available, total) = meminfo(text).unwrap();
        assert_eq!((available, total), (1_024_000_000, 16_384_000_000));
        assert!(low(available, total, false));
        assert!(meminfo("MemTotal: 1 kB\n").is_none());
        // macOS: a percentage.
        assert!(low(percent_free(true, 9).unwrap().0, 100, false));
        assert!(!low(percent_free(true, 40).unwrap().0, 100, false));
        assert!(percent_free(false, 9).is_none());
        assert!(percent_free(true, -1).is_none());
        assert!(percent_free(true, 101).is_none());
    }

    #[test]
    fn low_memory_clears_only_well_over_the_line() {
        // Low: it stays so up to 15% free, and clears over it.
        for free in [9, 10, 12, 15] {
            assert!(low(free, 100, true), "{free}% free");
        }
        assert!(!low(16, 100, true));
        // Not low: it becomes so only under 10%.
        for free in [10, 12, 15, 16] {
            assert!(!low(free, 100, false), "{free}% free");
        }
        // Wobbling around 10% flips nothing once low.
        let mut now = low(9, 100, false);
        for free in [11, 9, 12, 10, 14] {
            now = low(free, 100, now);
            assert!(now, "{free}% free");
        }
        // Big numbers do not overflow.
        assert!(!low(u64::MAX, u64::MAX, true));
        assert!(low(u64::MAX / 20, u64::MAX, false));
    }

    /// Whatever this OS is, it says how much memory is free.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn memory_is_known_on_every_os_h7_runs_on() {
        let (available, total) = memory().unwrap();
        assert!(total > 0 && available <= total, "{available} of {total}");
    }
}
