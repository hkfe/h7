//! Key events to commands, per mode.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use super::app::Mode;

/// What a key asks for. Which commands a key can produce depends on the mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    // Normal mode (some also in Approval mode).
    /// Send the input (Enter).
    Submit,
    /// Shift+Enter, Alt+Enter, Ctrl+J.
    Newline,
    Insert(char),
    Backspace,
    Delete,
    Left,
    Right,
    Home,
    /// End of the input line, or back to following the transcript when it is
    /// scrolled up.
    End,
    /// Ctrl+Left.
    WordLeft,
    /// Ctrl+Right.
    WordRight,
    /// Ctrl+A: the start of the input line.
    LineStart,
    /// Ctrl+E: the end of the input line.
    LineEnd,
    /// Ctrl+U: delete back to the start of the line.
    KillToStart,
    /// Ctrl+K: delete to the end of the line.
    KillToEnd,
    /// Alt+Backspace: delete the word before the cursor.
    KillWordBack,
    /// Ctrl+R: search the history of sent inputs.
    HistorySearch,
    /// History or the line above.
    Up,
    /// History or the line below.
    Down,
    /// Interrupt the running turn, or clear the input when idle.
    Escape,
    /// Interrupt the running turn, or quit when pressed twice within 2 s.
    CtrlC,
    /// Quit when the input is empty.
    CtrlD,
    /// Ctrl+N.
    NewSession,
    /// Ctrl+S.
    OpenSwitcher,
    /// Ctrl+W: close the active session after a y/n confirmation.
    CloseSession,
    PageUp,
    PageDown,
    /// Ctrl+End: jump to the bottom and follow.
    Bottom,
    /// F1.
    Help,
    /// F2: focus the next plugin panel.
    FocusPanels,
    /// Ctrl+O: show or hide the hidden rows of every item.
    ExpandAll,
    /// Ctrl+Up: select items one by one (browse mode).
    Browse,
    /// Alt+Up: scroll so the previous user prompt is the top row.
    PrevPrompt,
    /// Alt+Down: scroll so the next user prompt is the top row.
    NextPrompt,
    /// Enter or Space in browse mode: open or close the selected item.
    Toggle,
    /// Tab: complete a `/command` name or its arguments.
    Complete,
    /// Shift+Tab: switch to the next permission mode.
    CycleMode,
    /// A key no built-in binding uses, normalised (`ctrl+r`); Normal mode.
    /// A plugin may have bound it.
    Bound(String),
    // Switcher, and browse mode (Up and Down).
    /// Up or k.
    SelectPrev,
    /// Down or j.
    SelectNext,
    /// Enter.
    SwitchTo,
    /// n.
    SwitcherNew,
    /// x.
    SwitcherClose,
    /// Esc.
    Back,
    /// `/` in the switcher: start the filter.
    FilterStart,
    /// A character typed while the switcher filter is on.
    FilterChar(char),
    /// Backspace while the switcher filter is on.
    FilterBackspace,
    /// Esc while the switcher filter is on: clear it and stay.
    FilterClear,
    // Approval.
    /// y (never Enter).
    Approve,
    /// n or Esc.
    Deny,
    /// v: show or hide the full input.
    ToggleInput,
    // Help and Screensaver.
    /// Any key: leave the overlay.
    Dismiss,
}

/// The help overlay, one group per area: (title, rows of (keys, what they
/// do)). The view renders every group from here; keys are spelled in lower
/// case with `+` between modifiers, as everywhere on screen.
pub const HELP: &[(&str, &[(&str, &str)])] = &[
    ("Input", INPUT_HELP),
    ("Transcript", TRANSCRIPT_HELP),
    ("Sessions", SESSIONS_HELP),
    ("Approval", APPROVAL_HELP),
    ("Browse", BROWSE_HELP),
    ("Panels", PANEL_HELP),
];

/// The keys of the sessions: the ones in Normal mode and the switcher's.
const SESSIONS_HELP: &[(&str, &str)] = &[
    (
        "ctrl+n, ctrl+s, ctrl+w",
        "new, switch, close (asks y/n) session",
    ),
    ("↑↓, k, j", "switcher: move; enter opens"),
    ("/", "switcher: filter by id, directory, model"),
    (
        "n, x, esc",
        "switcher: new, close, back (esc clears a filter first)",
    ),
];

/// The keys of browse mode (ctrl+up).
const BROWSE_HELP: &[(&str, &str)] = &[
    ("ctrl+up", "start; up, down pick an item"),
    (
        "enter, space, esc",
        "open or close it; leave (typing leaves too)",
    ),
];

/// The keys of the approval bar.
const APPROVAL_HELP: &[(&str, &str)] = &[
    ("y", "allow (not enter; after 1 s without typing)"),
    ("n, esc", "deny"),
    ("v", "show or hide the full input"),
    ("ctrl+s", "switch session"),
    ("pageup, pagedown", "scroll the transcript"),
];

/// The keys of the plugin panels (f2).
const PANEL_HELP: &[(&str, &str)] = &[
    ("f2", "focus the next plugin panel"),
    ("↑↓, enter", "move, choose"),
    ("esc", "back to the input"),
];

/// The keys of the transcript.
const TRANSCRIPT_HELP: &[(&str, &str)] = &[
    (
        "pageup, pagedown, wheel",
        "scroll (end, ctrl+end: the bottom)",
    ),
    (
        "ctrl+o, alt+up, alt+down",
        "hidden rows; previous, next prompt",
    ),
];

/// The keys of the input.
const INPUT_HELP: &[(&str, &str)] = &[
    ("enter", "send (starts a session if there is none)"),
    ("shift+enter, alt+enter, ctrl+j", "new line"),
    (
        "esc",
        "interrupt the running turn; if idle, clear the input",
    ),
    (
        "ctrl+c, ctrl+d",
        "interrupt; idle: twice quits, ctrl+d if empty",
    ),
    (
        "↑↓, ctrl+r",
        "input history, search it (ctrl+left/right: by word)",
    ),
    (
        "ctrl+a, e, u, k",
        "line start, end; delete to start, to end",
    ),
    (
        "alt+backspace, b, f",
        "delete word; move back, forward by word",
    ),
    ("f1, /help", "this help, with the commands"),
    ("tab", "complete a /command"),
    (
        "shift+tab",
        "next permission mode (/permissions lists them)",
    ),
];

/// Maps a key event in `mode` to a command. Only presses and repeats count:
/// on Windows crossterm also reports releases, which map to nothing.
pub fn map(key: &KeyEvent, mode: &Mode) -> Option<Command> {
    if key.kind == KeyEventKind::Release {
        return None;
    }
    match mode {
        Mode::Normal => normal(key),
        Mode::Switcher { filter, .. } => switcher(key, filter.is_some()),
        Mode::Permissions { .. } => permissions(key),
        Mode::Approval { .. } => approval(key),
        Mode::Browse { .. } => browse(key),
        Mode::Help | Mode::Screensaver => Some(Command::Dismiss),
    }
}

fn is_ctrl(key: &KeyEvent) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL)
}

fn is_ctrl_c(key: &KeyEvent) -> bool {
    key.code == KeyCode::Char('c') && is_ctrl(key)
}

/// A character typed without Ctrl or Alt; Ctrl+Alt together is AltGr on
/// Windows and types a character too.
pub(super) fn typed_char(key: &KeyEvent) -> Option<char> {
    let KeyCode::Char(c) = key.code else {
        return None;
    };
    let ctrl = is_ctrl(key);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    (ctrl == alt).then_some(c)
}

fn normal(key: &KeyEvent) -> Option<Command> {
    use Command::*;
    let ctrl = is_ctrl(key);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let newline_mods = KeyModifiers::SHIFT | KeyModifiers::ALT;
    Some(match key.code {
        KeyCode::Enter if key.modifiers.intersects(newline_mods) => Newline,
        KeyCode::Enter => Submit,
        KeyCode::Char(_) if typed_char(key).is_some() => Insert(typed_char(key)?),
        KeyCode::Char(c) if ctrl && !key.modifiers.contains(KeyModifiers::ALT) => {
            match c.to_ascii_lowercase() {
                'j' => Newline,
                'c' => CtrlC,
                'd' => CtrlD,
                'n' => NewSession,
                's' => OpenSwitcher,
                'w' => CloseSession,
                'o' => ExpandAll,
                'a' => LineStart,
                'e' => LineEnd,
                'u' => KillToStart,
                'k' => KillToEnd,
                'r' => HistorySearch,
                _ => return bound(key),
            }
        }
        KeyCode::Backspace if alt && !ctrl => KillWordBack,
        KeyCode::Char('b' | 'B') if alt && !ctrl => WordLeft,
        KeyCode::Char('f' | 'F') if alt && !ctrl => WordRight,
        KeyCode::Backspace => Backspace,
        KeyCode::Delete => Delete,
        KeyCode::Up if ctrl => Browse,
        KeyCode::Up if key.modifiers.contains(KeyModifiers::ALT) => PrevPrompt,
        KeyCode::Down if key.modifiers.contains(KeyModifiers::ALT) => NextPrompt,
        KeyCode::Left if ctrl => WordLeft,
        KeyCode::Right if ctrl => WordRight,
        KeyCode::Left => Left,
        KeyCode::Right => Right,
        KeyCode::Home => Home,
        KeyCode::End if ctrl => Bottom,
        KeyCode::End => End,
        KeyCode::Up => Up,
        KeyCode::Down => Down,
        KeyCode::Esc => Escape,
        KeyCode::PageUp => PageUp,
        KeyCode::PageDown => PageDown,
        KeyCode::F(1) => Help,
        KeyCode::F(2) => FocusPanels,
        KeyCode::Tab => Complete,
        KeyCode::BackTab => CycleMode,
        _ => return bound(key),
    })
}

/// The binding name of a key that has no built-in meaning, if it can be bound.
fn bound(key: &KeyEvent) -> Option<Command> {
    key_name(key).map(Command::Bound)
}

/// The keys with a built-in meaning in Normal mode, as binding names: a plugin
/// binding to one never fires.
pub const BUILTIN_KEYS: [&str; 16] = [
    "ctrl+a", "ctrl+c", "ctrl+d", "ctrl+e", "ctrl+j", "ctrl+k", "ctrl+n", "ctrl+o", "ctrl+r",
    "ctrl+s", "ctrl+u", "ctrl+w", "alt+b", "alt+f", "f1", "f2",
];

/// The name a plugin binds `key` by (`ctrl+r`, `alt+shift+x`, `f5`), in the form
/// of `h7_protocol::plugin::normalize_key`; `None` for a key that cannot be
/// bound (a plain character, Enter, the arrows...).
pub fn key_name(key: &KeyEvent) -> Option<String> {
    let ctrl = is_ctrl(key);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let (base, shift) = match key.code {
        KeyCode::Char(c) => {
            // Ctrl+Alt is AltGr on Windows: it types.
            if ctrl == alt && ctrl {
                return None;
            }
            if !(ctrl || alt) || !c.is_ascii_alphanumeric() {
                return None;
            }
            (
                c.to_ascii_lowercase().to_string(),
                key.modifiers.contains(KeyModifiers::SHIFT) || c.is_ascii_uppercase(),
            )
        }
        KeyCode::F(n) if (1..=12).contains(&n) => {
            (format!("f{n}"), key.modifiers.contains(KeyModifiers::SHIFT))
        }
        _ => return None,
    };
    let mut name = String::new();
    for (on, prefix) in [(ctrl, "ctrl+"), (alt, "alt+"), (shift, "shift+")] {
        if on {
            name.push_str(prefix);
        }
    }
    name.push_str(&base);
    Some(name)
}

fn switcher(key: &KeyEvent, filtering: bool) -> Option<Command> {
    use Command::*;
    if is_ctrl_c(key) {
        return Some(CtrlC);
    }
    if filtering {
        return match (key.code, typed_char(key)) {
            (KeyCode::Up, _) => Some(SelectPrev),
            (KeyCode::Down, _) => Some(SelectNext),
            (KeyCode::Enter, _) => Some(SwitchTo),
            (KeyCode::Esc, _) => Some(FilterClear),
            (KeyCode::Backspace, _) => Some(FilterBackspace),
            (_, Some(c)) if !c.is_control() => Some(FilterChar(c)),
            _ => None,
        };
    }
    Some(match (key.code, typed_char(key)) {
        (_, Some('/')) => FilterStart,
        (KeyCode::Up, _) | (_, Some('k')) => SelectPrev,
        (KeyCode::Down, _) | (_, Some('j')) => SelectNext,
        (KeyCode::Enter, _) => SwitchTo,
        (_, Some('n')) => SwitcherNew,
        (_, Some('x')) => SwitcherClose,
        (KeyCode::Esc, _) => Back,
        _ => return None,
    })
}

/// The permissions picker: the arrows move, Enter switches, Esc closes.
fn permissions(key: &KeyEvent) -> Option<Command> {
    use Command::*;
    if is_ctrl_c(key) {
        return Some(CtrlC);
    }
    Some(match key.code {
        KeyCode::Up => SelectPrev,
        KeyCode::Down => SelectNext,
        KeyCode::Enter => SwitchTo,
        KeyCode::Esc => Back,
        _ => return None,
    })
}

/// Browse mode: the arrows move, Enter and Space open or close the item,
/// Esc leaves, and typing leaves and types.
fn browse(key: &KeyEvent) -> Option<Command> {
    use Command::*;
    if is_ctrl_c(key) {
        return Some(CtrlC);
    }
    Some(match (key.code, typed_char(key)) {
        (KeyCode::Up, _) => SelectPrev,
        (KeyCode::Down, _) => SelectNext,
        (KeyCode::Enter, _) | (_, Some(' ')) => Toggle,
        (KeyCode::Esc, _) => Back,
        (_, Some(c)) => Insert(c),
        _ => return None,
    })
}

/// Approval mode. Only `y` allows: Enter, with any modifier, never answers,
/// so a message being typed when the bar appears cannot allow a tool call.
/// Other typing goes on into the input.
fn approval(key: &KeyEvent) -> Option<Command> {
    use Command::*;
    if is_ctrl_c(key) {
        return Some(CtrlC);
    }
    if key.code == KeyCode::Char('s') && is_ctrl(key) {
        return Some(OpenSwitcher);
    }
    if key.code == KeyCode::F(2) {
        return Some(FocusPanels);
    }
    if key.code == KeyCode::Char('j') && is_ctrl(key) && !key.modifiers.contains(KeyModifiers::ALT)
    {
        return Some(Newline);
    }
    let newline_mods = KeyModifiers::SHIFT | KeyModifiers::ALT;
    Some(match (key.code, typed_char(key)) {
        (KeyCode::Enter, _) if key.modifiers.intersects(newline_mods) => Newline,
        (KeyCode::Enter, _) => return None,
        (_, Some('y' | 'Y')) => Approve,
        (KeyCode::Esc, _) | (_, Some('n' | 'N')) => Deny,
        (_, Some('v' | 'V')) => ToggleInput,
        (_, Some(c)) => Insert(c),
        (KeyCode::Backspace, _) => Backspace,
        (KeyCode::PageUp, _) => PageUp,
        (KeyCode::PageDown, _) => PageDown,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    fn plain(code: KeyCode) -> KeyEvent {
        press(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        press(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn approval() -> Mode {
        Mode::Approval {
            approval_id: "a1".into(),
        }
    }

    #[test]
    fn normal_mode_keys() {
        use Command::*;
        let shift = KeyModifiers::SHIFT;
        let alt = KeyModifiers::ALT;
        let ctrl_mod = KeyModifiers::CONTROL;
        let table = [
            (plain(KeyCode::Enter), Some(Submit)),
            (press(KeyCode::Enter, shift), Some(Newline)),
            (press(KeyCode::Enter, alt), Some(Newline)),
            (ctrl('j'), Some(Newline)),
            (plain(KeyCode::Char('a')), Some(Insert('a'))),
            (press(KeyCode::Char('A'), shift), Some(Insert('A'))),
            // AltGr arrives as Ctrl+Alt on Windows.
            (press(KeyCode::Char('@'), ctrl_mod | alt), Some(Insert('@'))),
            (press(KeyCode::Char('x'), alt), Some(Bound("alt+x".into()))),
            (plain(KeyCode::Backspace), Some(Backspace)),
            (plain(KeyCode::Delete), Some(Delete)),
            (plain(KeyCode::Left), Some(Left)),
            (plain(KeyCode::Right), Some(Right)),
            (press(KeyCode::Left, ctrl_mod), Some(WordLeft)),
            (press(KeyCode::Right, ctrl_mod), Some(WordRight)),
            (plain(KeyCode::Home), Some(Home)),
            (plain(KeyCode::End), Some(End)),
            (press(KeyCode::End, ctrl_mod), Some(Bottom)),
            (plain(KeyCode::Up), Some(Up)),
            (plain(KeyCode::Down), Some(Down)),
            (plain(KeyCode::Esc), Some(Escape)),
            (ctrl('c'), Some(CtrlC)),
            (ctrl('d'), Some(CtrlD)),
            (ctrl('n'), Some(NewSession)),
            (ctrl('s'), Some(OpenSwitcher)),
            (ctrl('w'), Some(CloseSession)),
            (ctrl('q'), Some(Bound("ctrl+q".into()))),
            (plain(KeyCode::PageUp), Some(PageUp)),
            (plain(KeyCode::PageDown), Some(PageDown)),
            (plain(KeyCode::F(1)), Some(Help)),
            (plain(KeyCode::F(2)), Some(FocusPanels)),
            (plain(KeyCode::Tab), Some(Complete)),
            (plain(KeyCode::BackTab), Some(CycleMode)),
            (press(KeyCode::BackTab, shift), Some(CycleMode)),
            (press(KeyCode::Tab, shift), Some(Complete)),
        ];
        for (key, expected) in table {
            assert_eq!(map(&key, &Mode::Normal), expected, "{key:?}");
        }
    }

    #[test]
    fn key_names_follow_the_protocol_form() {
        let name = |key: KeyEvent| key_name(&key);
        assert_eq!(name(ctrl('r')), Some("ctrl+r".into()));
        assert_eq!(
            name(press(
                KeyCode::Char('X'),
                KeyModifiers::ALT | KeyModifiers::SHIFT
            )),
            Some("alt+shift+x".into())
        );
        assert_eq!(name(plain(KeyCode::F(5))), Some("f5".into()));
        assert_eq!(name(plain(KeyCode::Char('r'))), None);
        assert_eq!(name(plain(KeyCode::Enter)), None);
        for key in ["ctrl+r", "alt+shift+x", "f5", "ctrl+5"] {
            assert_eq!(
                h7_protocol::plugin::normalize_key(key).as_deref(),
                Some(key)
            );
        }
    }

    #[test]
    fn readline_keys_map() {
        let n = Mode::Normal;
        assert_eq!(map(&ctrl('a'), &n), Some(Command::LineStart));
        assert_eq!(map(&ctrl('e'), &n), Some(Command::LineEnd));
        assert_eq!(map(&ctrl('u'), &n), Some(Command::KillToStart));
        assert_eq!(map(&ctrl('k'), &n), Some(Command::KillToEnd));
        assert_eq!(
            map(&press(KeyCode::Backspace, KeyModifiers::ALT), &n),
            Some(Command::KillWordBack)
        );
        assert_eq!(
            map(&press(KeyCode::Char('b'), KeyModifiers::ALT), &n),
            Some(Command::WordLeft)
        );
        assert_eq!(
            map(&press(KeyCode::Char('f'), KeyModifiers::ALT), &n),
            Some(Command::WordRight)
        );
        assert_eq!(map(&ctrl('r'), &n), Some(Command::HistorySearch));
        assert_eq!(
            map(&ctrl('w'), &n),
            Some(Command::CloseSession),
            "Ctrl+W keeps its meaning"
        );
        for name in [
            "ctrl+a", "ctrl+e", "ctrl+u", "ctrl+k", "ctrl+r", "alt+b", "alt+f",
        ] {
            assert!(BUILTIN_KEYS.contains(&name), "{name}");
        }
        // Approval mode keeps its keys: Ctrl+U is not a readline key there.
        assert_ne!(map(&ctrl('u'), &approval()), Some(Command::KillToStart));
    }

    #[test]
    fn unbuilt_keys_map_to_bound_and_builtins_win() {
        let normal = |key: KeyEvent| map(&key, &Mode::Normal);
        assert_eq!(normal(ctrl('g')), Some(Command::Bound("ctrl+g".into())));
        assert_eq!(normal(ctrl('n')), Some(Command::NewSession));
        assert_eq!(normal(plain(KeyCode::F(1))), Some(Command::Help));
        assert_eq!(normal(plain(KeyCode::F(2))), Some(Command::FocusPanels));
        assert_eq!(
            normal(plain(KeyCode::F(3))),
            Some(Command::Bound("f3".into()))
        );
        assert_eq!(
            normal(press(KeyCode::Char('x'), KeyModifiers::ALT)),
            Some(Command::Bound("alt+x".into()))
        );
        for name in BUILTIN_KEYS {
            assert!(h7_protocol::plugin::normalize_key(name).is_some());
        }
    }

    #[test]
    fn transcript_keys_map_in_normal_mode() {
        let normal = Mode::Normal;
        assert_eq!(map(&ctrl('o'), &normal), Some(Command::ExpandAll));
        assert_eq!(
            map(&press(KeyCode::Up, KeyModifiers::CONTROL), &normal),
            Some(Command::Browse)
        );
        assert_eq!(
            map(&press(KeyCode::Up, KeyModifiers::ALT), &normal),
            Some(Command::PrevPrompt)
        );
        assert_eq!(
            map(&press(KeyCode::Down, KeyModifiers::ALT), &normal),
            Some(Command::NextPrompt)
        );
        // Plain arrows still walk the input history.
        assert_eq!(map(&plain(KeyCode::Up), &normal), Some(Command::Up));
    }

    #[test]
    fn browse_mode_moves_toggles_and_leaves() {
        let m = Mode::Browse { item: 3 };
        assert_eq!(map(&plain(KeyCode::Up), &m), Some(Command::SelectPrev));
        assert_eq!(map(&plain(KeyCode::Down), &m), Some(Command::SelectNext));
        assert_eq!(map(&plain(KeyCode::Enter), &m), Some(Command::Toggle));
        assert_eq!(map(&plain(KeyCode::Char(' ')), &m), Some(Command::Toggle));
        assert_eq!(map(&plain(KeyCode::Esc), &m), Some(Command::Back));
        assert_eq!(map(&ctrl('c'), &m), Some(Command::CtrlC));
        // Typing returns to the input and types.
        assert_eq!(
            map(&plain(KeyCode::Char('a')), &m),
            Some(Command::Insert('a'))
        );
        assert_eq!(
            map(&plain(KeyCode::Char('k')), &m),
            Some(Command::Insert('k'))
        );
    }

    #[test]
    fn f2_focuses_panels_in_approval_mode_too() {
        let mode = Mode::Approval {
            approval_id: "a".into(),
        };
        assert_eq!(
            map(&plain(KeyCode::F(2)), &mode),
            Some(Command::FocusPanels)
        );
    }

    #[test]
    fn switcher_keys() {
        use Command::*;
        let mode = Mode::Switcher {
            selected: 0,
            filter: None,
        };
        let table = [
            (plain(KeyCode::Up), Some(SelectPrev)),
            (plain(KeyCode::Char('k')), Some(SelectPrev)),
            (plain(KeyCode::Down), Some(SelectNext)),
            (plain(KeyCode::Char('j')), Some(SelectNext)),
            (plain(KeyCode::Enter), Some(SwitchTo)),
            (plain(KeyCode::Char('n')), Some(SwitcherNew)),
            (plain(KeyCode::Char('x')), Some(SwitcherClose)),
            (plain(KeyCode::Esc), Some(Back)),
            (plain(KeyCode::Char('/')), Some(FilterStart)),
            (ctrl('c'), Some(CtrlC)),
            (plain(KeyCode::Char('q')), None),
        ];
        for (key, expected) in table {
            assert_eq!(map(&key, &mode), expected, "{key:?}");
        }
    }

    #[test]
    fn while_filtering_characters_edit_the_filter() {
        use Command::*;
        let mode = Mode::Switcher {
            selected: 0,
            filter: Some(String::new()),
        };
        let table = [
            (plain(KeyCode::Char('n')), Some(FilterChar('n'))),
            (plain(KeyCode::Char('x')), Some(FilterChar('x'))),
            (plain(KeyCode::Char('/')), Some(FilterChar('/'))),
            (plain(KeyCode::Backspace), Some(FilterBackspace)),
            (plain(KeyCode::Esc), Some(FilterClear)),
            (plain(KeyCode::Up), Some(SelectPrev)),
            (plain(KeyCode::Down), Some(SelectNext)),
            (plain(KeyCode::Enter), Some(SwitchTo)),
            (ctrl('c'), Some(CtrlC)),
        ];
        for (key, expected) in table {
            assert_eq!(map(&key, &mode), expected, "{key:?}");
        }
    }

    #[test]
    fn permissions_picker_keys() {
        use Command::*;
        let mode = Mode::Permissions {
            session_id: "s1".into(),
            entries: Vec::new(),
            selected: 0,
        };
        let table = [
            (plain(KeyCode::Up), Some(SelectPrev)),
            (plain(KeyCode::Down), Some(SelectNext)),
            (plain(KeyCode::Enter), Some(SwitchTo)),
            (plain(KeyCode::Esc), Some(Back)),
            (ctrl('c'), Some(CtrlC)),
            (plain(KeyCode::Char('x')), None),
            (plain(KeyCode::BackTab), None),
        ];
        for (key, expected) in table {
            assert_eq!(map(&key, &mode), expected, "{key:?}");
        }
    }

    #[test]
    fn approval_keys() {
        use Command::*;
        let table = [
            (plain(KeyCode::Char('y')), Some(Approve)),
            (
                press(KeyCode::Char('Y'), KeyModifiers::SHIFT),
                Some(Approve),
            ),
            // Enter never allows, whatever the modifiers.
            (plain(KeyCode::Enter), None),
            (press(KeyCode::Enter, KeyModifiers::CONTROL), None),
            (press(KeyCode::Enter, KeyModifiers::SHIFT), Some(Newline)),
            (press(KeyCode::Enter, KeyModifiers::ALT), Some(Newline)),
            (ctrl('j'), Some(Newline)),
            (plain(KeyCode::Char('n')), Some(Deny)),
            (plain(KeyCode::Esc), Some(Deny)),
            (plain(KeyCode::Char('v')), Some(ToggleInput)),
            (plain(KeyCode::PageUp), Some(PageUp)),
            (plain(KeyCode::PageDown), Some(PageDown)),
            (ctrl('c'), Some(CtrlC)),
            (ctrl('s'), Some(OpenSwitcher)),
            (plain(KeyCode::Char('a')), Some(Insert('a'))),
            (plain(KeyCode::Backspace), Some(Backspace)),
            (ctrl('q'), None),
        ];
        for (key, expected) in table {
            assert_eq!(map(&key, &approval()), expected, "{key:?}");
        }
    }

    #[test]
    fn any_key_dismisses_help_and_the_screensaver() {
        for mode in [Mode::Help, Mode::Screensaver] {
            for key in [plain(KeyCode::Esc), plain(KeyCode::Char('z')), ctrl('c')] {
                assert_eq!(map(&key, &mode), Some(Command::Dismiss), "{mode:?}");
            }
        }
    }

    #[test]
    fn only_presses_and_repeats_count() {
        let modes = [
            Mode::Normal,
            Mode::Switcher {
                selected: 0,
                filter: None,
            },
            Mode::Permissions {
                session_id: "s1".into(),
                entries: Vec::new(),
                selected: 0,
            },
            approval(),
            Mode::Help,
            Mode::Screensaver,
        ];
        for mode in &modes {
            let mut key = plain(KeyCode::Esc);
            key.kind = KeyEventKind::Release;
            assert_eq!(map(&key, mode), None, "{mode:?}");
            key.kind = KeyEventKind::Repeat;
            assert!(map(&key, mode).is_some(), "{mode:?}");
            key.kind = KeyEventKind::Press;
            assert!(map(&key, mode).is_some(), "{mode:?}");
        }
    }

    /// The (keys, description) rows of the help section titled `title`.
    fn section(title: &str) -> Vec<&'static str> {
        HELP.iter()
            .find(|(t, _)| *t == title)
            .map(|(_, rows)| rows.iter().map(|(keys, _)| *keys).collect())
            .unwrap_or_default()
    }

    fn assert_lists(title: &str, expected: &[&str]) {
        let keys = section(title);
        assert!(!keys.is_empty(), "no {title} section");
        for expected in expected {
            assert!(
                keys.iter().any(|k| k.contains(expected)),
                "{expected} missing from {title}"
            );
        }
    }

    #[test]
    fn help_lists_every_normal_mode_key() {
        let expected = [
            "enter",
            "shift+enter",
            "esc",
            "ctrl+c",
            "ctrl+d",
            "ctrl+n",
            "ctrl+s",
            "ctrl+w",
            "pageup",
            "wheel",
            "↑↓",
            "f1",
            "ctrl+o",
            "alt+up",
            "alt+down",
        ];
        let all: Vec<&str> = ["Input", "Transcript", "Sessions"]
            .iter()
            .flat_map(|title| section(title))
            .collect();
        for key in expected {
            assert!(all.iter().any(|k| k.contains(key)), "{key} missing");
        }
        assert_lists("Browse", &["ctrl+up", "enter", "space", "esc"]);
    }

    #[test]
    fn help_lists_shift_tab_and_permissions() {
        assert_lists("Input", &["shift+tab"]);
        let rows = HELP.iter().find(|(t, _)| *t == "Input").unwrap().1;
        assert!(rows.iter().any(|(_, what)| what.contains("permission")));
        assert!(!rows.iter().any(|(_, what)| what.contains("/mode")));
    }

    #[test]
    fn help_lists_the_switcher_and_approval_keys_in_their_own_groups() {
        assert_eq!(
            HELP.iter().map(|(title, _)| *title).collect::<Vec<_>>(),
            [
                "Input",
                "Transcript",
                "Sessions",
                "Approval",
                "Browse",
                "Panels"
            ]
        );
        assert_lists("Sessions", &["↑↓", "j", "k", "/", "n", "x", "esc"]);
        assert_lists("Approval", &["y", "n", "esc", "v"]);
        assert_lists("Panels", &["f2", "enter", "esc"]);
        for (title, rows) in HELP {
            for (keys, what) in *rows {
                assert!(!keys.is_empty() && !what.is_empty(), "{title}");
                assert_eq!(*keys, keys.to_lowercase(), "{keys}");
            }
        }
    }
}
