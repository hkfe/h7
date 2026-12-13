//! Key events to commands, per mode.

use std::collections::BTreeMap;
use std::path::Path;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use super::app::Mode;

/// What a key asks for. Which commands a key can produce depends on the mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    // Normal mode (some also in Approval mode).
    /// Send the input (Enter).
    Submit,
    /// Shift+Enter, Alt+Enter (or a key bound to `newline`).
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
    /// Back a word.
    WordLeft,
    /// Forward a word.
    WordRight,
    /// The start of the input line.
    LineStart,
    /// The end of the input line.
    LineEnd,
    /// Delete back to the start of the line.
    KillToStart,
    /// Delete to the end of the line.
    KillToEnd,
    /// Delete the word before the cursor.
    KillWordBack,
    /// Search the history of sent inputs.
    HistorySearch,
    /// History or the line above.
    Up,
    /// History or the line below.
    Down,
    /// Interrupt the running turn, or clear the input when idle.
    Escape,
    /// Interrupt the running turn, or quit when pressed twice within 2 s.
    CtrlC,
    /// Quit when the input is empty (the `quit` action).
    CtrlD,
    /// Start a new session.
    NewSession,
    /// The session switcher.
    OpenSwitcher,
    /// The session before the active one in the list.
    PrevSession,
    /// The session after the active one in the list.
    NextSession,
    /// Close the active session after a y/n confirmation.
    CloseSession,
    PageUp,
    PageDown,
    /// Jump to the bottom and follow.
    Bottom,
    /// The help (F1).
    Help,
    /// Focus the next plugin panel.
    FocusPanels,
    /// Show or hide the hidden rows of every item.
    ExpandAll,
    /// Select items one by one (browse mode).
    Browse,
    /// Scroll so the previous user prompt is the top row.
    PrevPrompt,
    /// Scroll so the next user prompt is the top row.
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

/// What a key can be bound to in `[keys]` of `config.toml`: every
/// feature of the UI that is not one of the fixed keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Action {
    Help,
    ExpandAll,
    NewSession,
    Sessions,
    CloseSession,
    PrevSession,
    NextSession,
    Quit,
    Newline,
    HistorySearch,
    LineStart,
    LineEnd,
    KillToStart,
    KillToEnd,
    KillWordBack,
    WordLeft,
    WordRight,
    Bottom,
    Browse,
    PrevPrompt,
    NextPrompt,
    FocusPanels,
}

/// Every action: its name in `[keys]` and what the help says it does.
pub const ACTIONS: &[(Action, &str, &str)] = &[
    (Action::Help, "help", "this help, with the commands"),
    (
        Action::ExpandAll,
        "expand_all",
        "open every call (again: auto)",
    ),
    (Action::NewSession, "new_session", "new session"),
    (Action::Sessions, "sessions", "the session switcher"),
    (
        Action::CloseSession,
        "close_session",
        "close this session (asks y/n)",
    ),
    (Action::PrevSession, "prev_session", "previous session"),
    (Action::NextSession, "next_session", "next session"),
    (Action::Quit, "quit", "quit when the input is empty"),
    (Action::Newline, "newline", "new line"),
    (
        Action::HistorySearch,
        "history_search",
        "search the input history",
    ),
    (Action::LineStart, "line_start", "start of the line"),
    (Action::LineEnd, "line_end", "end of the line"),
    (
        Action::KillToStart,
        "kill_to_start",
        "delete to the start of the line",
    ),
    (
        Action::KillToEnd,
        "kill_to_end",
        "delete to the end of the line",
    ),
    (
        Action::KillWordBack,
        "kill_word_back",
        "delete the word before the cursor",
    ),
    (Action::WordLeft, "word_left", "back a word"),
    (Action::WordRight, "word_right", "forward a word"),
    (Action::Bottom, "bottom", "the bottom, following again"),
    (
        Action::Browse,
        "browse",
        "browse: up, down pick an item; enter, space open it",
    ),
    (Action::PrevPrompt, "prev_prompt", "previous prompt"),
    (Action::NextPrompt, "next_prompt", "next prompt"),
    (
        Action::FocusPanels,
        "focus_panels",
        "focus the next plugin panel",
    ),
];

impl Action {
    /// The action called `name` in `[keys]`.
    pub fn parse(name: &str) -> Option<Action> {
        ACTIONS
            .iter()
            .find(|(_, n, _)| *n == name)
            .map(|(action, _, _)| *action)
    }

    /// What the help says the action does.
    pub fn describe(self) -> &'static str {
        ACTIONS
            .iter()
            .find(|(a, _, _)| *a == self)
            .map_or("", |(_, _, what)| what)
    }

    /// The command a key bound to the action gives.
    pub fn command(self) -> Command {
        match self {
            Action::Help => Command::Help,
            Action::ExpandAll => Command::ExpandAll,
            Action::NewSession => Command::NewSession,
            Action::Sessions => Command::OpenSwitcher,
            Action::CloseSession => Command::CloseSession,
            Action::PrevSession => Command::PrevSession,
            Action::NextSession => Command::NextSession,
            Action::Quit => Command::CtrlD,
            Action::Newline => Command::Newline,
            Action::HistorySearch => Command::HistorySearch,
            Action::LineStart => Command::LineStart,
            Action::LineEnd => Command::LineEnd,
            Action::KillToStart => Command::KillToStart,
            Action::KillToEnd => Command::KillToEnd,
            Action::KillWordBack => Command::KillWordBack,
            Action::WordLeft => Command::WordLeft,
            Action::WordRight => Command::WordRight,
            Action::Bottom => Command::Bottom,
            Action::Browse => Command::Browse,
            Action::PrevPrompt => Command::PrevPrompt,
            Action::NextPrompt => Command::NextPrompt,
            Action::FocusPanels => Command::FocusPanels,
        }
    }
}

/// The bindable keys bound by default: F1 for the help and Ctrl+O for the
/// tool tree. `"f1" = "none"` in `[keys]` frees one.
pub const DEFAULT_KEYS: [(&str, Action); 2] = [("f1", Action::Help), ("ctrl+o", Action::ExpandAll)];

/// The text-editing keys `keys.emacs = true` binds.
pub const EMACS_KEYS: [(&str, Action); 9] = [
    ("ctrl+a", Action::LineStart),
    ("ctrl+e", Action::LineEnd),
    ("ctrl+u", Action::KillToStart),
    ("ctrl+k", Action::KillToEnd),
    ("alt+b", Action::WordLeft),
    ("alt+f", Action::WordRight),
    ("ctrl+left", Action::WordLeft),
    ("ctrl+right", Action::WordRight),
    ("alt+backspace", Action::KillWordBack),
];

/// The keys whose meaning is fixed: `[keys]` can neither rebind nor free
/// them, and no plugin gets them.
pub const FIXED_KEYS: [&str; 17] = [
    "enter",
    "shift+enter",
    "alt+enter",
    "esc",
    "ctrl+c",
    "tab",
    "shift+tab",
    "up",
    "down",
    "left",
    "right",
    "home",
    "end",
    "pageup",
    "pagedown",
    "backspace",
    "delete",
];

/// The keys named in the binding form other than characters and F-keys.
const NAMED_KEYS: [&str; 14] = [
    "up",
    "down",
    "left",
    "right",
    "home",
    "end",
    "pageup",
    "pagedown",
    "backspace",
    "delete",
    "insert",
    "enter",
    "tab",
    "esc",
];

/// The bindable keys and what they do: the defaults, then what `[keys]`
/// adds, changes or frees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    bindings: BTreeMap<String, Action>,
}

impl Default for Keymap {
    fn default() -> Self {
        Keymap {
            bindings: DEFAULT_KEYS
                .iter()
                .map(|(key, action)| ((*key).to_owned(), *action))
                .collect(),
        }
    }
}

impl Keymap {
    /// The keymap `[keys]` in the `config.toml` text `text` makes, and what
    /// in it was ignored and why. A config that does not parse gives the
    /// defaults, and no warning: the theme reports it.
    pub fn from_toml(text: &str) -> (Keymap, Vec<String>) {
        let mut map = Keymap::default();
        let mut warnings = Vec::new();
        let Ok(table) = text.parse::<toml::Table>() else {
            return (map, warnings);
        };
        let Some(keys) = table.get("keys") else {
            return (map, warnings);
        };
        let Some(keys) = keys.as_table() else {
            warnings.push("[keys] must be a table".to_owned());
            return (map, warnings);
        };
        match keys.get("emacs") {
            None | Some(toml::Value::Boolean(false)) => {}
            Some(toml::Value::Boolean(true)) => {
                for (key, action) in EMACS_KEYS {
                    map.bindings.insert(key.to_owned(), action);
                }
            }
            Some(_) => warnings.push("keys.emacs is true or false".to_owned()),
        }
        for (key, value) in keys {
            if key == "emacs" {
                continue;
            }
            let Some(name) = normalize_binding(key) else {
                warnings.push(format!("`{key}` is not a key"));
                continue;
            };
            if FIXED_KEYS.contains(&name.as_str()) {
                warnings.push(format!("{name} cannot be rebound"));
                continue;
            }
            match value.as_str() {
                Some("none") => {
                    map.bindings.remove(&name);
                }
                Some(action) => match Action::parse(action) {
                    Some(action) => {
                        map.bindings.insert(name, action);
                    }
                    None => warnings.push(format!("`{action}` is not an action ({name})")),
                },
                None => warnings.push(format!("{name}: the action is a string")),
            }
        }
        (map, warnings)
    }

    /// The keymap of the `config.toml` at `path`, the defaults when there
    /// is none, and what in it was ignored (one line).
    pub fn load(path: &Path) -> (Keymap, Option<String>) {
        let Ok(text) = std::fs::read_to_string(path) else {
            return (Keymap::default(), None);
        };
        let (map, warnings) = Keymap::from_toml(&text);
        let warning = (!warnings.is_empty()).then(|| warnings.join("; "));
        (map, warning)
    }

    /// What the key named `name` (`binding_name`) does, if it is bound.
    pub fn get(&self, name: &str) -> Option<Action> {
        self.bindings.get(name).copied()
    }

    /// The keys bound to `action`, in name order.
    pub fn keys_for(&self, action: Action) -> Vec<&str> {
        self.bindings
            .iter()
            .filter(|(_, a)| **a == action)
            .map(|(key, _)| key.as_str())
            .collect()
    }
}

#[cfg(test)]
impl Keymap {
    /// Every key the UI had before the minimal defaults, bound through
    /// `[keys]`: what the tests of those features drive the UI with.
    pub fn classic() -> Keymap {
        let (map, warnings) = Keymap::from_toml(
            "[keys]\nemacs = true\n\"ctrl+n\" = \"new_session\"\n\"ctrl+s\" = \"sessions\"\n\
             \"ctrl+w\" = \"close_session\"\n\"ctrl+d\" = \"quit\"\n\
             \"ctrl+r\" = \"history_search\"\n\"ctrl+j\" = \"newline\"\n\
             \"ctrl+end\" = \"bottom\"\n\"ctrl+up\" = \"browse\"\n\
             \"alt+up\" = \"prev_prompt\"\n\"alt+down\" = \"next_prompt\"\n\
             f2 = \"focus_panels\"\n",
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        map
    }
}

/// A key as `[keys]` spells it (`Ctrl+S`, `alt+up`, `F1`), normalised to
/// the form `binding_name` gives (lower case, modifiers in the order ctrl,
/// alt, shift); `None` when it names no key or names a typed character.
pub fn normalize_binding(key: &str) -> Option<String> {
    let lower = key.trim().to_ascii_lowercase();
    let mut parts: Vec<&str> = lower.split('+').map(str::trim).collect();
    let last = parts.pop()?;
    let (mut ctrl, mut alt, mut shift) = (false, false, false);
    for part in parts {
        let flag = match part {
            "ctrl" | "control" => &mut ctrl,
            "alt" | "meta" => &mut alt,
            "shift" => &mut shift,
            _ => return None,
        };
        if *flag {
            return None;
        }
        *flag = true;
    }
    let base = match last {
        "escape" => "esc",
        "pgup" => "pageup",
        "pgdn" => "pagedown",
        "del" => "delete",
        "return" => "enter",
        other => other,
    };
    let function_key = base
        .strip_prefix('f')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=12).contains(&n));
    let character = base.len() == 1 && base.chars().all(|c| c.is_ascii_alphanumeric());
    let ok = function_key || NAMED_KEYS.contains(&base) || (character && (ctrl || alt));
    if !ok {
        return None;
    }
    let mut out = String::new();
    for (on, prefix) in [(ctrl, "ctrl+"), (alt, "alt+"), (shift, "shift+")] {
        if on {
            out.push_str(prefix);
        }
    }
    out.push_str(base);
    Some(out)
}

/// The name of `key` in `[keys]`: `key_name`'s, or for the named keys
/// (`alt+up`, `ctrl+end`, `alt+backspace`, `shift+tab`) the same form.
pub fn binding_name(key: &KeyEvent) -> Option<String> {
    if let Some(name) = key_name(key) {
        return Some(name);
    }
    let base = match key.code {
        KeyCode::Up => "up",
        KeyCode::Down => "down",
        KeyCode::Left => "left",
        KeyCode::Right => "right",
        KeyCode::Home => "home",
        KeyCode::End => "end",
        KeyCode::PageUp => "pageup",
        KeyCode::PageDown => "pagedown",
        KeyCode::Backspace => "backspace",
        KeyCode::Delete => "delete",
        KeyCode::Insert => "insert",
        KeyCode::Enter => "enter",
        KeyCode::Tab | KeyCode::BackTab => "tab",
        KeyCode::Esc => "esc",
        _ => return None,
    };
    let shift = key.modifiers.contains(KeyModifiers::SHIFT) || key.code == KeyCode::BackTab;
    let mut name = String::new();
    for (on, prefix) in [
        (is_ctrl(key), "ctrl+"),
        (key.modifiers.contains(KeyModifiers::ALT), "alt+"),
        (shift, "shift+"),
    ] {
        if on {
            name.push_str(prefix);
        }
    }
    name.push_str(base);
    Some(name)
}

/// One group of the help: its title and rows of (keys, what they do).
pub type HelpGroup = (String, Vec<(String, String)>);

/// The help overlay, one group per area, listing the fixed keys and exactly
/// the bound ones. Keys are spelled in lower case with `+` between
/// modifiers, as everywhere on screen.
pub fn help(keymap: &Keymap) -> Vec<HelpGroup> {
    let row = |keys: &str, what: &str| (keys.to_owned(), what.to_owned());
    let bound = |action: Action| keymap.keys_for(action).join(", ");
    let mut input = vec![
        row("enter", "send (starts a session if there is none)"),
        row("shift+enter, alt+enter", "new line"),
        row(
            "esc",
            "interrupt the running turn; if idle, clear the input",
        ),
        row("ctrl+c", "interrupt; idle: twice quits"),
        row("↑↓", "input history"),
        row("tab", "complete a /command"),
        row("shift+tab", "next permission mode (skips bypass)"),
    ];
    let help_keys = bound(Action::Help);
    input.push(if help_keys.is_empty() {
        row("/help", "this help, with the commands")
    } else {
        row(
            &format!("{help_keys}, /help"),
            "this help, with the commands",
        )
    });
    let mut transcript = vec![
        row("pageup, pagedown, wheel", "scroll (end: the bottom)"),
        row("click", "open or close one call"),
    ];
    let expand = bound(Action::ExpandAll);
    if !expand.is_empty() {
        transcript.push(row(&expand, Action::ExpandAll.describe()));
    }
    let sessions = vec![
        row(
            "/sessions, /new, /close",
            "switch, new, close (asks y/n) session",
        ),
        row("↑↓, k, j", "switcher: move; enter opens"),
        row("/", "switcher: filter by id, directory, model"),
        row(
            "n, x, esc",
            "switcher: new, close, back (esc clears a filter first)",
        ),
    ];
    let approval = vec![
        row("y", "allow (not enter; after 1 s without typing)"),
        row("n, esc", "deny"),
        row("v", "show or hide the full input"),
        row("pageup, pagedown", "scroll the transcript"),
    ];
    let focus = bound(Action::FocusPanels);
    let panels = vec![
        if focus.is_empty() {
            row("/panels", "focus the next plugin panel")
        } else {
            row(&format!("{focus}, /panels"), "focus the next plugin panel")
        },
        row("↑↓, enter", "move, choose"),
        row("esc", "back to the input"),
    ];
    let mut groups = vec![
        ("Input".to_owned(), input),
        ("Transcript".to_owned(), transcript),
        ("Sessions".to_owned(), sessions),
        ("Approval".to_owned(), approval),
    ];
    let browse = bound(Action::Browse);
    if !browse.is_empty() {
        groups.push((
            "Browse".to_owned(),
            vec![
                row(&browse, "start; up, down pick an item"),
                row(
                    "enter, space, esc",
                    "open or close it; leave (typing leaves too)",
                ),
            ],
        ));
    }
    groups.push(("Panels".to_owned(), panels));
    // The rest of what `[keys]` binds; the actions above show where they
    // belong.
    let shown_above = [
        Action::Help,
        Action::ExpandAll,
        Action::Browse,
        Action::FocusPanels,
    ];
    let mine: Vec<(String, String)> = ACTIONS
        .iter()
        .filter(|(action, _, _)| !shown_above.contains(action))
        .filter_map(|(action, _, what)| {
            let keys = bound(*action);
            (!keys.is_empty()).then(|| row(&keys, what))
        })
        .collect();
    if !mine.is_empty() {
        groups.push(("Your keys".to_owned(), mine));
    }
    groups
}

/// Maps a key event in `mode` to a command. Only presses and repeats count:
/// on Windows crossterm also reports releases, which map to nothing.
pub fn map(key: &KeyEvent, mode: &Mode, keymap: &Keymap) -> Option<Command> {
    if key.kind == KeyEventKind::Release {
        return None;
    }
    match mode {
        Mode::Normal => normal(key, keymap),
        Mode::Switcher { filter, .. } => switcher(key, filter.is_some()),
        Mode::Pick { .. } => permissions(key),
        Mode::Approval { .. } => approval(key, keymap),
        // The app reads the keys of the question picker and `/jobs` itself.
        Mode::Question(_) | Mode::Jobs(_) | Mode::Plugins(_) => None,
        Mode::Browse { .. } => browse(key),
        Mode::Help | Mode::Tunnel { .. } | Mode::Screensaver => Some(Command::Dismiss),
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

/// Normal mode: a key `keymap` binds does what it is bound to; then the
/// fixed keys; anything else is left to the plugins (`Bound`).
fn normal(key: &KeyEvent, keymap: &Keymap) -> Option<Command> {
    use Command::*;
    if let Some(action) = binding_name(key).and_then(|name| keymap.get(&name)) {
        return Some(action.command());
    }
    let ctrl = is_ctrl(key);
    let newline_mods = KeyModifiers::SHIFT | KeyModifiers::ALT;
    Some(match key.code {
        KeyCode::Enter if key.modifiers.intersects(newline_mods) => Newline,
        KeyCode::Enter => Submit,
        KeyCode::Char(_) if typed_char(key).is_some() => Insert(typed_char(key)?),
        KeyCode::Char(c) if ctrl && c.eq_ignore_ascii_case(&'c') => CtrlC,
        KeyCode::Backspace => Backspace,
        KeyCode::Delete => Delete,
        KeyCode::Left => Left,
        KeyCode::Right => Right,
        KeyCode::Home => Home,
        KeyCode::End => End,
        KeyCode::Up => Up,
        KeyCode::Down => Down,
        KeyCode::Esc => Escape,
        KeyCode::PageUp => PageUp,
        KeyCode::PageDown => PageDown,
        KeyCode::Tab => Complete,
        KeyCode::BackTab => CycleMode,
        _ => return bound(key),
    })
}

/// The binding name of a key that has no built-in meaning, if it can be bound.
fn bound(key: &KeyEvent) -> Option<Command> {
    key_name(key).map(Command::Bound)
}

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
fn approval(key: &KeyEvent, keymap: &Keymap) -> Option<Command> {
    use Command::*;
    if is_ctrl_c(key) {
        return Some(CtrlC);
    }
    // Of the bound keys, those that make sense while the bar waits.
    let usable = [Action::Sessions, Action::FocusPanels, Action::Newline];
    if let Some(action) = binding_name(key)
        .and_then(|name| keymap.get(&name))
        .filter(|action| usable.contains(action))
    {
        return Some(action.command());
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

    /// `super::map` with the default keymap.
    fn map(key: &KeyEvent, mode: &Mode) -> Option<Command> {
        super::map(key, mode, &Keymap::default())
    }

    /// The keymap of a `config.toml` that has no mistakes.
    fn keymap(config: &str) -> Keymap {
        let (map, warnings) = Keymap::from_toml(config);
        assert!(warnings.is_empty(), "{warnings:?}");
        map
    }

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
            (ctrl('j'), Some(Bound("ctrl+j".into()))),
            (plain(KeyCode::Char('a')), Some(Insert('a'))),
            (press(KeyCode::Char('A'), shift), Some(Insert('A'))),
            // AltGr arrives as Ctrl+Alt on Windows.
            (press(KeyCode::Char('@'), ctrl_mod | alt), Some(Insert('@'))),
            (press(KeyCode::Char('x'), alt), Some(Bound("alt+x".into()))),
            (plain(KeyCode::Backspace), Some(Backspace)),
            (plain(KeyCode::Delete), Some(Delete)),
            (plain(KeyCode::Left), Some(Left)),
            (plain(KeyCode::Right), Some(Right)),
            (press(KeyCode::Left, ctrl_mod), Some(Left)),
            (press(KeyCode::Right, ctrl_mod), Some(Right)),
            (plain(KeyCode::Home), Some(Home)),
            (plain(KeyCode::End), Some(End)),
            (press(KeyCode::End, ctrl_mod), Some(End)),
            (plain(KeyCode::Up), Some(Up)),
            (plain(KeyCode::Down), Some(Down)),
            (plain(KeyCode::Esc), Some(Escape)),
            (ctrl('c'), Some(CtrlC)),
            (ctrl('d'), Some(Bound("ctrl+d".into()))),
            (ctrl('n'), Some(Bound("ctrl+n".into()))),
            (ctrl('s'), Some(Bound("ctrl+s".into()))),
            (ctrl('w'), Some(Bound("ctrl+w".into()))),
            (ctrl('o'), Some(ExpandAll)),
            (ctrl('q'), Some(Bound("ctrl+q".into()))),
            (plain(KeyCode::PageUp), Some(PageUp)),
            (plain(KeyCode::PageDown), Some(PageDown)),
            (plain(KeyCode::F(1)), Some(Help)),
            (plain(KeyCode::F(2)), Some(Bound("f2".into()))),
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
    fn only_the_minimal_keys_are_bound_by_default() {
        let n = Mode::Normal;
        for key in [
            ctrl('a'),
            ctrl('e'),
            ctrl('u'),
            ctrl('k'),
            ctrl('r'),
            ctrl('n'),
            ctrl('s'),
            ctrl('w'),
            ctrl('d'),
            ctrl('j'),
            press(KeyCode::Char('b'), KeyModifiers::ALT),
            press(KeyCode::Char('f'), KeyModifiers::ALT),
            plain(KeyCode::F(2)),
        ] {
            assert!(
                matches!(map(&key, &n), Some(Command::Bound(_))),
                "{key:?} is free for a plugin"
            );
        }
        // Unbound modified arrows and Backspace act as the plain key.
        for (key, modifiers) in [
            (KeyCode::Up, KeyModifiers::CONTROL),
            (KeyCode::Up, KeyModifiers::ALT),
            (KeyCode::Down, KeyModifiers::ALT),
            (KeyCode::Backspace, KeyModifiers::ALT),
        ] {
            let plain_command = map(&plain(key), &n);
            assert_eq!(map(&press(key, modifiers), &n), plain_command, "{key:?}");
        }
        assert_eq!(map(&plain(KeyCode::F(1)), &n), Some(Command::Help));
        assert_eq!(map(&ctrl('o'), &n), Some(Command::ExpandAll));
    }

    #[test]
    fn the_emacs_preset_binds_the_editing_keys() {
        let map = keymap("[keys]\nemacs = true\n");
        let n = Mode::Normal;
        let alt = KeyModifiers::ALT;
        let table = [
            (ctrl('a'), Command::LineStart),
            (ctrl('e'), Command::LineEnd),
            (ctrl('u'), Command::KillToStart),
            (ctrl('k'), Command::KillToEnd),
            (press(KeyCode::Backspace, alt), Command::KillWordBack),
            (press(KeyCode::Char('b'), alt), Command::WordLeft),
            (press(KeyCode::Char('f'), alt), Command::WordRight),
            (
                press(KeyCode::Left, KeyModifiers::CONTROL),
                Command::WordLeft,
            ),
            (
                press(KeyCode::Right, KeyModifiers::CONTROL),
                Command::WordRight,
            ),
        ];
        for (key, expected) in table {
            assert_eq!(super::map(&key, &n, &map), Some(expected), "{key:?}");
        }
        // Approval mode keeps its keys: Ctrl+U is not an editing key there.
        assert_ne!(
            super::map(&ctrl('u'), &approval(), &map),
            Some(Command::KillToStart)
        );
        // A key of the preset can be bound to something else.
        let map = keymap("[keys]\nemacs = true\n\"ctrl+k\" = \"sessions\"\n");
        assert_eq!(
            super::map(&ctrl('k'), &n, &map),
            Some(Command::OpenSwitcher)
        );
        assert_eq!(super::map(&ctrl('a'), &n, &map), Some(Command::LineStart));
    }

    #[test]
    fn keys_table_binds_frees_and_refuses() {
        let n = Mode::Normal;
        let map = keymap(
            "theme = \"ember\"\n[keys]\n\"Ctrl+S\" = \"sessions\"\n\"ctrl+n\" = \"new_session\"\n\
             \"alt+up\" = \"prev_session\"\n\"alt+down\" = \"next_session\"\n\"f1\" = \"none\"\n\
             \"ctrl+end\" = \"bottom\"\n\"ctrl+up\" = \"browse\"\n\"f2\" = \"focus_panels\"\n",
        );
        let table = [
            (ctrl('s'), Command::OpenSwitcher),
            (ctrl('n'), Command::NewSession),
            (press(KeyCode::Up, KeyModifiers::ALT), Command::PrevSession),
            (
                press(KeyCode::Down, KeyModifiers::ALT),
                Command::NextSession,
            ),
            (press(KeyCode::End, KeyModifiers::CONTROL), Command::Bottom),
            (press(KeyCode::Up, KeyModifiers::CONTROL), Command::Browse),
            (plain(KeyCode::F(2)), Command::FocusPanels),
            (plain(KeyCode::F(1)), Command::Bound("f1".into())),
            (ctrl('o'), Command::ExpandAll),
        ];
        for (key, expected) in table {
            assert_eq!(super::map(&key, &n, &map), Some(expected), "{key:?}");
        }
        // Bound keys that make sense there work while an approval waits.
        assert_eq!(
            super::map(&ctrl('s'), &approval(), &map),
            Some(Command::OpenSwitcher)
        );
        assert_eq!(
            super::map(&plain(KeyCode::F(2)), &approval(), &map),
            Some(Command::FocusPanels)
        );
        assert_eq!(super::map(&ctrl('n'), &approval(), &map), None);

        let (map, warnings) = Keymap::from_toml(
            "[keys]\nemacs = 1\nenter = \"help\"\n\"ctrl+c\" = \"none\"\n\"ctrl+g\" = \"fly\"\n\
             \"hyper+x\" = \"help\"\nx = \"help\"\n\"ctrl+h\" = 3\n",
        );
        assert_eq!(map, Keymap::default());
        assert_eq!(warnings.len(), 7, "{warnings:?}");
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("enter cannot be rebound"))
        );
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("`fly` is not an action"))
        );
        // No `[keys]`, or a config that does not parse: the defaults.
        assert_eq!(keymap("theme = \"dusk\"\n"), Keymap::default());
        assert_eq!(Keymap::from_toml("[[[").0, Keymap::default());
    }

    #[test]
    fn every_action_has_a_name_and_a_description() {
        for (action, name, what) in ACTIONS {
            assert_eq!(Action::parse(name), Some(*action));
            assert!(!what.is_empty());
        }
        for key in ["F1", "ctrl+O", "Alt+Up", "ctrl+pgdn", "shift+tab", "ctrl+5"] {
            let name = normalize_binding(key).unwrap();
            assert_eq!(normalize_binding(&name).as_deref(), Some(name.as_str()));
        }
        assert_eq!(normalize_binding("x"), None);
        assert_eq!(normalize_binding("shift+x"), None);
        assert_eq!(normalize_binding("ctrl+ctrl+x"), None);
        assert_eq!(
            binding_name(&press(KeyCode::BackTab, KeyModifiers::SHIFT)).as_deref(),
            Some("shift+tab")
        );
        assert_eq!(
            binding_name(&press(KeyCode::Up, KeyModifiers::ALT)).as_deref(),
            Some("alt+up")
        );
    }

    #[test]
    fn unbound_keys_map_to_bound_and_bound_keys_win() {
        let normal = |key: KeyEvent| map(&key, &Mode::Normal);
        assert_eq!(normal(ctrl('g')), Some(Command::Bound("ctrl+g".into())));
        assert_eq!(normal(plain(KeyCode::F(1))), Some(Command::Help));
        assert_eq!(
            normal(plain(KeyCode::F(3))),
            Some(Command::Bound("f3".into()))
        );
        assert_eq!(
            normal(press(KeyCode::Char('x'), KeyModifiers::ALT)),
            Some(Command::Bound("alt+x".into()))
        );
        for (name, _) in DEFAULT_KEYS.iter().chain(EMACS_KEYS.iter()) {
            assert_eq!(normalize_binding(name).as_deref(), Some(*name));
        }
    }

    #[test]
    fn transcript_keys_map_in_normal_mode() {
        let normal = Mode::Normal;
        assert_eq!(map(&ctrl('o'), &normal), Some(Command::ExpandAll));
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
        let mode = Mode::Pick {
            session_id: "s1".into(),
            command: "permissions".into(),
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
            (ctrl('j'), None),
            (plain(KeyCode::Char('n')), Some(Deny)),
            (plain(KeyCode::Esc), Some(Deny)),
            (plain(KeyCode::Char('v')), Some(ToggleInput)),
            (plain(KeyCode::PageUp), Some(PageUp)),
            (plain(KeyCode::PageDown), Some(PageDown)),
            (ctrl('c'), Some(CtrlC)),
            (ctrl('s'), None),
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
            Mode::Pick {
                session_id: "s1".into(),
                command: "permissions".into(),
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

    /// The keys column of the help section titled `title`.
    fn section(keymap: &Keymap, title: &str) -> Vec<String> {
        help(keymap)
            .into_iter()
            .find(|(t, _)| t == title)
            .map(|(_, rows)| rows.into_iter().map(|(keys, _)| keys).collect())
            .unwrap_or_default()
    }

    fn assert_lists(keymap: &Keymap, title: &str, expected: &[&str]) {
        let keys = section(keymap, title);
        assert!(!keys.is_empty(), "no {title} section");
        for expected in expected {
            assert!(
                keys.iter().any(|k| k.contains(expected)),
                "{expected} missing from {title}"
            );
        }
    }

    /// Every key the help lists.
    fn listed(keymap: &Keymap) -> Vec<String> {
        help(keymap)
            .into_iter()
            .flat_map(|(_, rows)| rows)
            .flat_map(|(keys, _)| keys.split(", ").map(str::to_owned).collect::<Vec<_>>())
            .collect()
    }

    #[test]
    fn help_lists_the_default_keys_and_no_others() {
        let map = Keymap::default();
        let expected = [
            "enter",
            "shift+enter",
            "esc",
            "ctrl+c",
            "pageup",
            "wheel",
            "↑↓",
            "f1",
            "ctrl+o",
            "tab",
            "shift+tab",
        ];
        let all = listed(&map);
        for key in expected {
            assert!(all.iter().any(|k| k.contains(key)), "{key} missing");
        }
        for key in [
            "ctrl+n", "ctrl+s", "ctrl+w", "ctrl+r", "ctrl+up", "alt+up", "f2", "ctrl+j",
        ] {
            assert!(!all.iter().any(|k| k.contains(key)), "{key} listed");
        }
        assert_lists(&map, "Sessions", &["/sessions", "/new", "/close"]);
        assert_lists(&map, "Panels", &["/panels"]);
        assert!(section(&map, "Browse").is_empty());
        assert!(section(&map, "Your keys").is_empty());
    }

    #[test]
    fn help_lists_the_keys_the_config_binds() {
        let map = keymap(
            "[keys]\nemacs = true\nf1 = \"none\"\n\"ctrl+s\" = \"sessions\"\n\
             \"ctrl+up\" = \"browse\"\nf2 = \"focus_panels\"\n",
        );
        let all = listed(&map);
        assert!(!all.iter().any(|k| k == "f1"), "f1 was freed");
        assert_lists(&map, "Input", &["/help"]);
        assert_lists(&map, "Browse", &["ctrl+up"]);
        assert_lists(&map, "Panels", &["f2"]);
        assert_lists(
            &map,
            "Your keys",
            &[
                "ctrl+s",
                "ctrl+a",
                "ctrl+e",
                "ctrl+u",
                "ctrl+k",
                "alt+b",
                "alt+backspace",
            ],
        );
    }

    #[test]
    fn help_lists_shift_tab_and_permissions() {
        let map = Keymap::default();
        assert_lists(&map, "Input", &["shift+tab"]);
        let groups = help(&map);
        let rows = &groups.iter().find(|(t, _)| t == "Input").unwrap().1;
        assert!(rows.iter().any(|(_, what)| what.contains("permission")));
        assert!(!rows.iter().any(|(_, what)| what.contains("/mode")));
    }

    #[test]
    fn help_lists_the_switcher_and_approval_keys_in_their_own_groups() {
        let map = Keymap::default();
        assert_eq!(
            help(&map)
                .iter()
                .map(|(title, _)| title.as_str())
                .collect::<Vec<_>>(),
            ["Input", "Transcript", "Sessions", "Approval", "Panels"]
        );
        assert_lists(&map, "Sessions", &["↑↓", "j", "k", "/", "n", "x", "esc"]);
        assert_lists(&map, "Approval", &["y", "n", "esc", "v"]);
        assert_lists(&map, "Panels", &["enter", "esc"]);
        let bound = keymap("[keys]\nemacs = true\n\"ctrl+up\" = \"browse\"\n");
        for (title, rows) in help(&bound) {
            for (keys, what) in rows {
                assert!(!keys.is_empty() && !what.is_empty(), "{title}");
                assert_eq!(keys, keys.to_lowercase(), "{keys}");
            }
        }
    }
}
