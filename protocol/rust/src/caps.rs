//! Capabilities: what a protocol-7 client says it understands, in its
//! declaration's `caps`. The server grants those it knows (`ALL`) and
//! sends nothing gated by one it did not grant. A protocol-6 (legacy)
//! client is granted none, and gets everything, as before.
//!
//! Each capability is added in the change that makes it mean something.

/// `screen` and `popup` UI pieces.
pub const UI_SCREEN: &str = "ui.screen";
/// `keys` UI pieces, and `ui.key`.
pub const UI_KEYS: &str = "ui.keys";
/// `list` UI pieces.
pub const UI_LIST: &str = "ui.list";
/// `form` UI pieces, and `ui.form.reply`.
pub const UI_FORM: &str = "ui.form";
/// Image attachments.
pub const IMAGES: &str = "images";
/// The error codes after `internal`, and `retry`, `after_ms` and
/// `details` on errors.
pub const ERRORS_V2: &str = "errors.v2";
/// Protocol 7: concurrent request lanes. Replies can arrive out of order.
pub const LANES: &str = "lanes";

/// `claude:` names in `commands.list` for the Claude commands H7's side
/// shadows (with `sends`), and `session.send` of `/claude:name ...` sent
/// to Claude as `/name ...`. The `claude:` prefix is read in any case;
/// the name, and the check for a real `claude:name` command, are matched
/// as typed.
pub const COMMANDS_CLAUDE: &str = "commands.claude";

/// Protocol 7: `debug.tap`, `debug.untap` and `debug.state`. Any client
/// on the pipe may ask for it (the pipe is the user's own); a client of
/// kind `debug` is read-only besides.
pub const DEBUG: &str = "debug";

/// `tool_output` events are what a tool adds to its output, which may end
/// mid-line: the next goes on with that line. Without it, each is whole
/// lines, as before (a line still open is sent again, whole).
pub const OUTPUT_DELTA: &str = "output.delta";

/// The tap's `lock` kind: a server without it takes a filter naming
/// `lock` but never sends one, so `h7 debug --kind lock` checks first.
/// A client not granted it may not name `lock` (`forbidden`).
pub const DEBUG_LOCK: &str = "debug.lock";

/// Protocol 7: `update_ready`, while `h7 update` waits for every thread
/// to be idle before it switches.
pub const UPDATE: &str = "update";

/// Protocol 8: plugin views (`view.mount`, `view.patch`, `view.unmount`,
/// `view.event`, `view.resync`, `view.size`); the declaration's `view`
/// says what the client draws. Granted only on a protocol-8 connection,
/// and never to a client of kind `debug` (read-only, it could not size a
/// window nor resync a view).
pub const VIEW: &str = "view";

/// Context chips (design spec 10.4): `chips` messages for the threads
/// the client is on, and `session.chip_remove`.
pub const CHIPS: &str = "chips";

/// `clipboard.copy` and `clipboard.read`, which the client answers with
/// `clipboard.reply`: the Clipboard service of plugin API v2 copies
/// through a window, so it works over SSH.
pub const CLIPBOARD: &str = "clipboard";

/// `session.seen`: the client says when an approval's card is on screen
/// (not merely in a thread it is on), for the Approvals service's `Seen`.
pub const APPROVALS_SEEN: &str = "approvals.seen";

/// `window.state`: the window reports the terminal's focus and how long
/// since its last key or click, for the Windows service's `Focused`,
/// `IdleMs` and `Windows.Focused`.
pub const WINDOW_STATE: &str = "window.state";

/// Every capability this build can grant.
pub const ALL: &[&str] = &[
    UI_SCREEN,
    UI_KEYS,
    UI_LIST,
    IMAGES,
    ERRORS_V2,
    LANES,
    DEBUG,
    UI_FORM,
    OUTPUT_DELTA,
    COMMANDS_CLAUDE,
    DEBUG_LOCK,
    UPDATE,
    VIEW,
    CHIPS,
    CLIPBOARD,
    APPROVALS_SEEN,
    WINDOW_STATE,
];

/// A set of capabilities from [`ALL`], one bit each.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CapSet(u64);

impl CapSet {
    /// The capabilities of `asked` this build knows; the rest are dropped.
    pub fn grant<S: AsRef<str>>(asked: &[S]) -> CapSet {
        let mut set = CapSet::default();
        for cap in asked {
            if let Some(i) = ALL.iter().position(|known| *known == cap.as_ref()) {
                set.0 |= 1u64 << i;
            }
        }
        set
    }

    /// The set without `cap`.
    pub fn without(self, cap: &str) -> CapSet {
        match ALL.iter().position(|known| *known == cap) {
            Some(i) => CapSet(self.0 & !(1u64 << i)),
            None => self,
        }
    }

    pub fn has(self, cap: &str) -> bool {
        ALL.iter()
            .position(|known| *known == cap)
            .is_some_and(|i| self.0 & (1u64 << i) != 0)
    }

    /// The names, in [`ALL`]'s order.
    pub fn names(self) -> Vec<String> {
        (ALL.iter().enumerate())
            .filter(|(i, _)| self.0 & (1u64 << i) != 0)
            .map(|(_, cap)| cap.to_string())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_caps_are_granted() {
        let set = CapSet::grant(&["ui.list", "teleport", "images"]);
        assert!(set.has(UI_LIST) && set.has(IMAGES));
        assert!(!set.has(UI_SCREEN) && !set.has("teleport"));
        assert_eq!(set.names(), ["ui.list", "images"]);
        assert_eq!(CapSet::grant::<&str>(&[]), CapSet::default());
    }

    #[test]
    fn without_drops_one_cap() {
        let set = CapSet::grant(&["view", "lanes"]).without(VIEW);
        assert_eq!(set.names(), ["lanes"]);
        assert_eq!(set.without("teleport"), set);
    }

    #[test]
    fn every_cap_fits_the_set() {
        assert!(ALL.len() <= 64);
    }
}
