//! The key map (spec §6.7): every binding is an action with an id
//! `<plugin>.<name>` (`agents.threads`). Plugins give default keys; the
//! user's `config.toml [keys]` replaces them, a folder's `.h7/config.toml
//! [keys]` may only take keys away. A key is one key (`ctrl+b`) or a chord
//! (`"<leader>g s"`), and the leader is `ctrl+space` unless `[keys]
//! leader` says otherwise.
//!
//! Conflicts are found per mode, against H7's reserved keys and the bare
//! leader first, then between actions: a key the user bound in `[keys]`
//! goes first, then the first by tier (Official, Verified, Community,
//! Unverified), then by plugin name, keeps the key. Two keys conflict when
//! one is the other or starts it (`ctrl+b` and `ctrl+b x`). A key the user
//! bound that still loses is also a problem.
//!
//! Help and which-key read the resolved map. This stands in for
//! `server/h7-api/src/rt/keymap.rs` until the h7-api crate (M1.4) is on
//! this branch; it has no Lua in it, so it moves as it is.

use std::collections::{BTreeMap, BTreeSet};

/// The leader when `[keys] leader` is not set (decision D4).
pub const DEFAULT_LEADER: &str = "ctrl+space";

/// How long after a leader or a chord prefix which-key shows the next keys.
pub const WHICH_KEY_MS: u64 = 400;

/// Keys H7 uses in every mode: quit, copy, chats, the thread that needs
/// you, new line, the pager, unfolding tools, pasting images, splits and
/// scrolling. No plugin takes one.
pub const CORE_KEYS: &[&str] = &[
    "ctrl+c",
    "ctrl+d",
    "ctrl+r",
    "ctrl+n",
    "ctrl+j",
    "ctrl+o",
    "alt+o",
    "ctrl+v",
    "alt+v",
    "ctrl+w",
    "ctrl+up",
    "ctrl+down",
    "ctrl+home",
    "ctrl+end",
];

/// Keys the composer, the cards and the lists answer to. With any plain
/// character, no plugin takes one outside its own surface.
pub const INPUT_KEYS: &[&str] = &[
    "enter",
    "shift+enter",
    "alt+enter",
    "ctrl+enter",
    "esc",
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

/// What the conflict list names as the holder of a reserved key.
pub const H7: &str = "h7";

/// Where a binding applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Mode {
    /// Everywhere, unless a more specific mode maps the key.
    Global,
    /// While the input has text.
    Composer,
    /// While moving through the chat's rows.
    Transcript,
    /// While one of the plugin's floats, screens or splits has the focus.
    Surface,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        match s {
            "global" => Some(Mode::Global),
            "composer" => Some(Mode::Composer),
            "transcript" => Some(Mode::Transcript),
            "surface" => Some(Mode::Surface),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Mode::Global => "global",
            Mode::Composer => "composer",
            Mode::Transcript => "transcript",
            Mode::Surface => "surface",
        }
    }
}

/// A plugin's tier, first first: who keeps a key two plugins want.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tier {
    Official,
    Verified,
    Community,
    Unverified,
}

/// Where a binding's keys come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The plugin's own defaults.
    Default,
    /// `config.toml [keys]`.
    User,
    /// A folder's `.h7/config.toml [keys]`, which only takes keys away.
    Folder,
}

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Source::Default => "default",
            Source::User => "user",
            Source::Folder => "folder",
        }
    }
}

/// An action as a plugin declares it, with its default keys as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Action {
    /// `<plugin>.<name>`.
    pub id: String,
    pub plugin: String,
    pub tier: Tier,
    pub mode: Mode,
    /// Shown by which-key and in help.
    pub desc: String,
    /// `ctrl+b`, `"<leader>t"`, ...
    pub keys: Vec<String>,
}

/// One `[keys]` table: the leader, and the keys of each action it names.
/// An empty list unbinds the action.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Overrides {
    pub leader: Option<String>,
    pub keys: BTreeMap<String, Vec<String>>,
}

impl Overrides {
    /// Reads a `[keys]` table. What is wrong in it is left out, one line
    /// each in the problems.
    pub fn read(table: &toml::Value) -> (Overrides, Vec<String>) {
        let mut out = Overrides::default();
        let mut problems = Vec::new();
        let Some(table) = table.as_table() else {
            problems.push("[keys] must be a table".to_string());
            return (out, problems);
        };
        for (name, value) in table {
            if name == "leader" {
                match value.as_str() {
                    Some(leader) => out.leader = Some(leader.to_string()),
                    None => problems.push("[keys] leader must be a string".to_string()),
                }
                continue;
            }
            out.read_action(name.clone(), value, &mut problems);
        }
        (out, problems)
    }

    /// Reads one action's keys. An unquoted `agents.threads = ...` or a
    /// `[keys.agents]` table is TOML for a nested table, so its names are
    /// joined with `.` back into the action's id.
    fn read_action(&mut self, id: String, value: &toml::Value, problems: &mut Vec<String>) {
        let keys = match value {
            toml::Value::Table(table) => {
                for (name, value) in table {
                    self.read_action(format!("{id}.{name}"), value, problems);
                }
                return;
            }
            toml::Value::String(key) => Some(vec![key.clone()]),
            toml::Value::Array(list) => list
                .iter()
                .map(|k| k.as_str().map(str::to_string))
                .collect::<Option<Vec<_>>>(),
            _ => None,
        };
        match keys {
            Some(keys) => {
                self.keys.insert(id, keys);
            }
            None => problems.push(format!("[keys] \"{id}\" must be a key or a list of keys")),
        }
    }
}

/// An action as the user sees it, after overrides and conflicts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    pub action: String,
    /// What runs it, each written as [`normalize`] writes it.
    pub keys: Vec<String>,
    pub mode: Mode,
    pub desc: String,
    pub source: Source,
}

/// A key two holders wanted in one mode: who kept it, who lost it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub mode: Mode,
    /// The key that lost.
    pub keys: String,
    /// The action that kept it, or [`H7`] for a reserved key.
    pub kept: String,
    pub lost: String,
}

/// The resolved key map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    pub leader: String,
    pub bindings: Vec<Binding>,
    pub conflicts: Vec<Conflict>,
    /// Keys that could not be read and folder lines that tried to bind.
    pub problems: Vec<String>,
}

/// The keys with a name that clients send, besides `space` and `f1` to
/// `f12`.
const NAMED_KEYS: &[&str] = &[
    "enter",
    "esc",
    "backspace",
    "delete",
    "tab",
    "left",
    "right",
    "up",
    "down",
    "home",
    "end",
    "pageup",
    "pagedown",
];

/// `f1` to `f12`.
fn function_key(name: &str) -> bool {
    (name.strip_prefix('f'))
        .and_then(|n| n.parse::<u8>().ok().filter(|_| !n.starts_with('0')))
        .is_some_and(|n| (1..=12).contains(&n))
}

/// One key as H7 names it: modifiers `ctrl+`, `alt+`, `shift+` in that
/// order, named keys in lower case (`esc`, `pageup`, `f2`), a character
/// as it is.
fn normalize_key(token: &str) -> Result<String, String> {
    let (mods, name) = match token.rsplit_once('+') {
        // `ctrl++`: the plus key.
        Some((mods, "")) if mods.ends_with('+') => (&mods[..mods.len() - 1], "+"),
        Some((_, "")) => return Err(format!("\"{token}\" has no key after its +")),
        Some((mods, name)) => (mods, name),
        None => ("", token),
    };
    let (mut ctrl, mut alt, mut shift) = (false, false, false);
    for m in mods.split('+').filter(|m| !m.is_empty()) {
        match m.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => ctrl = true,
            "alt" | "meta" => alt = true,
            "shift" => shift = true,
            _ => return Err(format!("\"{token}\": {m} is not ctrl, alt or shift")),
        }
    }
    let name = if name.chars().count() == 1 {
        // The terminal sends ctrl+b and alt+b in lower case.
        if ctrl || alt {
            name.to_lowercase()
        } else {
            name.to_string()
        }
    } else {
        match name.to_ascii_lowercase().as_str() {
            "escape" => "esc".to_string(),
            "return" => "enter".to_string(),
            "pgup" => "pageup".to_string(),
            "pgdn" => "pagedown".to_string(),
            other => other.to_string(),
        }
    };
    let single = name.chars().count() == 1;
    if !single && name != "space" && !NAMED_KEYS.contains(&name.as_str()) && !function_key(&name) {
        return Err(format!(
            "\"{token}\": {name} is not a key a client can send"
        ));
    }
    // Clients send a shifted character as itself (`A`), and a space
    // without ctrl or alt as a character.
    if single && shift {
        return Err(format!(
            "\"{token}\": write the shifted character itself, without shift+"
        ));
    }
    if name == "space" && (shift || !(ctrl || alt)) {
        return Err(format!(
            "\"{token}\": space is a key only with ctrl+ or alt+"
        ));
    }
    let mut out = String::new();
    if ctrl {
        out.push_str("ctrl+");
    }
    if alt {
        out.push_str("alt+");
    }
    if shift {
        out.push_str("shift+");
    }
    out.push_str(&name);
    Ok(out)
}

/// A key or chord as H7 writes it: its keys normalized, separated by one
/// space, with `<leader>` replaced by `leader`.
pub fn normalize(keys: &str, leader: &str) -> Result<String, String> {
    let mut out: Vec<String> = Vec::new();
    for token in keys.split_whitespace() {
        let mut rest = token;
        while let Some(after) = strip_leader(rest) {
            out.push(normalize_key(leader)?);
            rest = after;
        }
        if !rest.is_empty() {
            out.push(normalize_key(rest)?);
        }
    }
    if out.is_empty() {
        return Err(format!("\"{keys}\" is not a key"));
    }
    Ok(out.join(" "))
}

fn strip_leader(s: &str) -> Option<&str> {
    let head = s.get(..8)?;
    head.eq_ignore_ascii_case("<leader>").then_some(&s[8..])
}

/// True if a plugin cannot take `first` as a key's first key in `mode`.
fn reserved(first: &str, mode: Mode) -> bool {
    if CORE_KEYS.contains(&first) {
        return true;
    }
    // In its own surface a plugin has the input keys and characters.
    mode != Mode::Surface && (INPUT_KEYS.contains(&first) || first.chars().count() == 1)
}

/// The ids `[keys]` names that are none of `ids`, one line each. Kept
/// out of [`resolve`]: the home's `[keys]` serves the actions of every
/// runtime, so it is checked once against all of them.
pub fn unknown(ids: &BTreeSet<String>, user: &Overrides, folder: &Overrides) -> Vec<String> {
    let mut problems = Vec::new();
    for (table, o) in [("[keys]", user), ("a folder's [keys]", folder)] {
        for id in o.keys.keys() {
            if !ids.contains(id) {
                problems.push(format!(
                    "{table} \"{id}\" names no action, so it is ignored"
                ));
            }
        }
    }
    problems
}

/// True if one chord is the other or starts it.
pub fn overlaps(a: &str, b: &str) -> bool {
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    long == short || long.starts_with(&format!("{short} "))
}

/// Resolves the actions' keys: the user's overrides replace the defaults,
/// the folder's take keys away, then reserved keys and conflicts drop the
/// keys that lost. Bindings keep the actions' order.
pub fn resolve(actions: &[Action], user: &Overrides, folder: &Overrides) -> Keymap {
    let mut problems = Vec::new();
    if folder.leader.is_some() {
        problems.push("a folder's [keys] cannot set the leader; it may only unbind".to_string());
    }
    let leader = match user.leader.as_deref().map(|l| normalize_key(l.trim())) {
        // A reserved leader would make every chord H7's.
        Some(Ok(leader)) if reserved(&leader, Mode::Global) => {
            problems.push(format!(
                "[keys] leader: {leader} is H7's own key, so the leader stays {DEFAULT_LEADER}"
            ));
            DEFAULT_LEADER.to_string()
        }
        Some(Ok(leader)) => leader,
        Some(Err(why)) => {
            problems.push(format!("[keys] leader: {why}"));
            DEFAULT_LEADER.to_string()
        }
        None => DEFAULT_LEADER.to_string(),
    };
    let mut wanted: Vec<Binding> = Vec::new();
    for action in actions {
        let (written, source) = match user.keys.get(&action.id) {
            Some(keys) => (keys, Source::User),
            None => (&action.keys, Source::Default),
        };
        let mut keys: Vec<String> = Vec::new();
        for key in written {
            match normalize(key, &leader) {
                Ok(key) if !keys.contains(&key) => keys.push(key),
                Ok(_) => {}
                Err(why) => problems.push(format!("{}: {why}", action.id)),
            }
        }
        let mut source = source;
        if let Some(narrow) = folder.keys.get(&action.id) {
            let mut kept = Vec::new();
            for key in narrow {
                match normalize(key, &leader) {
                    Ok(key) if keys.contains(&key) => kept.push(key),
                    Ok(key) => problems.push(format!(
                        "{}: a folder's [keys] may only unbind; {key} is not bound, so it is ignored",
                        action.id
                    )),
                    Err(why) => problems.push(format!("{}: {why}", action.id)),
                }
            }
            keys.retain(|k| kept.contains(k));
            source = Source::Folder;
        }
        wanted.push(Binding {
            action: action.id.clone(),
            keys,
            mode: action.mode,
            desc: action.desc.clone(),
            source,
        });
    }

    // Who goes first for a contested key: the user's own keys, then tier,
    // then plugin name, then the order the actions came in.
    let by_user = |i: usize| user.keys.contains_key(&actions[i].id);
    let mut order: Vec<usize> = (0..actions.len()).collect();
    order.sort_by(|&a, &b| {
        let (x, y) = (&actions[a], &actions[b]);
        (!by_user(a), x.tier, &x.plugin, a).cmp(&(!by_user(b), y.tier, &y.plugin, b))
    });
    let mut conflicts = Vec::new();
    // The keys kept so far: mode, plugin, action, chord.
    let mut taken: Vec<(Mode, &str, &str, String)> = Vec::new();
    let mut kept_keys: Vec<Vec<String>> = vec![Vec::new(); wanted.len()];
    for &i in &order {
        let (action, binding) = (&actions[i], &wanted[i]);
        let mut lose = |key: &str, kept: &str| {
            if by_user(i) {
                problems.push(format!(
                    "{}: {key} is taken by {kept}, so it is not bound",
                    binding.action
                ));
            }
            conflicts.push(Conflict {
                mode: binding.mode,
                keys: key.to_string(),
                kept: kept.to_string(),
                lost: binding.action.clone(),
            });
        };
        for key in &binding.keys {
            let first = key.split(' ').next().unwrap_or_default();
            // Esc after the first key ends a pending chord in every
            // client, and the TUI acts on Ctrl+C before a chord sees it,
            // so a chord with either could never run.
            let esc_later = key
                .split(' ')
                .skip(1)
                .any(|k| k == "esc" || k.ends_with("+esc") || k == "ctrl+c");
            // The bare leader only starts chords, in every mode.
            if reserved(first, binding.mode) || *key == leader || esc_later {
                lose(key, H7);
                continue;
            }
            let holder = taken.iter().find(|(mode, plugin, id, other)| {
                *mode == binding.mode
                    && *id != binding.action
                    // Surfaces of two plugins never have the focus at once.
                    && (binding.mode != Mode::Surface || *plugin == action.plugin)
                    && overlaps(other, key)
            });
            if let Some((_, _, id, _)) = holder {
                lose(key, id);
                continue;
            }
            taken.push((binding.mode, &action.plugin, &binding.action, key.clone()));
            kept_keys[i].push(key.clone());
        }
    }
    let bindings = wanted
        .into_iter()
        .zip(kept_keys)
        .map(|(b, keys)| Binding { keys, ..b })
        .collect();
    Keymap {
        leader,
        bindings,
        conflicts,
        problems,
    }
}

impl Keymap {
    /// The keys bound to `action` now, for hints.
    pub fn keys_for(&self, action: &str) -> Vec<String> {
        (self.bindings.iter())
            .find(|b| b.action == action)
            .map(|b| b.keys.clone())
            .unwrap_or_default()
    }

    /// The binding `keys` runs in `mode`: the mode's own, else a global one.
    pub fn action_at(&self, mode: Mode, keys: &str) -> Option<&Binding> {
        let find = |m: Mode| {
            (self.bindings.iter()).find(|b| b.mode == m && b.keys.iter().any(|k| k == keys))
        };
        find(mode).or_else(|| find(Mode::Global))
    }

    /// which-key: after `prefix` in `mode`, each next key and what it does,
    /// sorted by key. A key that starts longer chords reads `+N keys`.
    pub fn next(&self, mode: Mode, prefix: &str) -> Vec<(String, String)> {
        let start = format!("{prefix} ");
        let mut next: BTreeMap<String, (Option<String>, usize)> = BTreeMap::new();
        let modes: &[Mode] = if mode == Mode::Global {
            &[Mode::Global]
        } else {
            &[mode, Mode::Global]
        };
        for &m in modes {
            for b in self.bindings.iter().filter(|b| b.mode == m) {
                for key in &b.keys {
                    let Some(rest) = key.strip_prefix(&start) else {
                        continue;
                    };
                    let (head, tail) = rest.split_once(' ').unwrap_or((rest, ""));
                    // The mode's own key hides the same global one.
                    if m == Mode::Global && mode != Mode::Global {
                        let full = format!("{start}{rest}");
                        if self.action_at(mode, &full).is_some_and(|o| o.mode == mode) {
                            continue;
                        }
                    }
                    let entry = next.entry(head.to_string()).or_insert((None, 0));
                    if tail.is_empty() {
                        entry.0.get_or_insert_with(|| b.desc.clone());
                    } else {
                        entry.1 += 1;
                    }
                }
            }
        }
        next.into_iter()
            .map(|(key, (desc, more))| {
                let what = match desc {
                    Some(desc) => desc,
                    None if more == 1 => "+1 key".to_string(),
                    None => format!("+{more} keys"),
                };
                (key, what)
            })
            .collect()
    }

    /// The help rows for the plugins' keys: the keys of each binding,
    /// joined, and what it does; in the bindings' order.
    pub fn help(&self) -> Vec<(String, String)> {
        (self.bindings.iter())
            .filter(|b| !b.keys.is_empty())
            .map(|b| (b.keys.join(", "), b.desc.clone()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action(id: &str, tier: Tier, mode: Mode, keys: &[&str]) -> Action {
        let plugin = id.split('.').next().unwrap().to_string();
        Action {
            id: id.to_string(),
            plugin,
            tier,
            mode,
            desc: id.split('.').nth(1).unwrap().to_string(),
            keys: keys.iter().map(|k| k.to_string()).collect(),
        }
    }

    fn none() -> Overrides {
        Overrides::default()
    }

    fn user(toml: &str) -> Overrides {
        let table: toml::Table = toml.parse().unwrap();
        let (o, problems) = Overrides::read(&toml::Value::Table(table));
        assert_eq!(problems, Vec::<String>::new());
        o
    }

    #[test]
    fn keys_and_chords_are_written_one_way() {
        assert_eq!(normalize("Ctrl+B", "ctrl+space").unwrap(), "ctrl+b");
        assert_eq!(
            normalize("shift+alt+Escape", "ctrl+space").unwrap(),
            "alt+shift+esc"
        );
        assert_eq!(
            normalize("<leader>g  s", "ctrl+space").unwrap(),
            "ctrl+space g s"
        );
        assert_eq!(normalize("<leader>t", "alt+x").unwrap(), "alt+x t");
        assert_eq!(normalize("ctrl+ ", "alt+x").unwrap_or_default(), "");
        assert!(normalize("", "ctrl+space").is_err());
        assert!(normalize("hyper+k", "ctrl+space").is_err());
        assert_eq!(normalize("ctrl++", "ctrl+space").unwrap(), "ctrl++");
        assert_eq!(normalize("G", "ctrl+space").unwrap(), "G");
        assert_eq!(normalize("F2", "ctrl+space").unwrap(), "f2");
        assert_eq!(normalize("alt+space", "ctrl+space").unwrap(), "alt+space");
    }

    #[test]
    fn a_key_no_client_sends_is_a_problem() {
        for bad in [
            "ctrl+spcae",
            "f13",
            "f0",
            "shift+a",
            "shift+space",
            "space",
            "ctrl+other",
        ] {
            assert!(normalize(bad, "ctrl+space").is_err(), "{bad}");
        }
        let actions = [action(
            "git.status",
            Tier::Official,
            Mode::Global,
            &["<leader>g"],
        )];
        let map = resolve(&actions, &user("leader = \"f1x\""), &none());
        assert_eq!(map.leader, DEFAULT_LEADER);
        assert!(
            map.problems.iter().any(|p| p.contains("f1x")),
            "{:?}",
            map.problems
        );
    }

    #[test]
    fn the_leader_defaults_to_ctrl_space_and_the_user_can_move_it() {
        let actions = [action(
            "agents.threads",
            Tier::Official,
            Mode::Global,
            &["<leader>t"],
        )];
        let map = resolve(&actions, &none(), &none());
        assert_eq!(map.leader, DEFAULT_LEADER);
        assert_eq!(map.keys_for("agents.threads"), ["ctrl+space t"]);
        let map = resolve(&actions, &user("leader = \"alt+k\""), &none());
        assert_eq!(map.keys_for("agents.threads"), ["alt+k t"]);
    }

    #[test]
    fn user_overrides_replace_the_defaults_and_an_empty_list_unbinds() {
        let actions = [
            action("agents.threads", Tier::Official, Mode::Global, &["ctrl+b"]),
            action("saver.idle", Tier::Official, Mode::Global, &["ctrl+s"]),
            action("git.status", Tier::Community, Mode::Global, &["ctrl+g"]),
        ];
        let o = user(
            "\"agents.threads\" = [\"ctrl+b\", \"<leader>t\"]\n\"saver.idle\" = []\n\"git.status\" = \"f5\"",
        );
        let map = resolve(&actions, &o, &none());
        assert_eq!(map.keys_for("agents.threads"), ["ctrl+b", "ctrl+space t"]);
        assert_eq!(map.keys_for("saver.idle"), Vec::<String>::new());
        assert_eq!(map.keys_for("git.status"), ["f5"]);
        assert_eq!(map.bindings[0].source, Source::User);
        assert!(
            map.conflicts.is_empty() && map.problems.is_empty(),
            "{map:?}"
        );
    }

    #[test]
    fn a_folder_may_unbind_but_not_bind() {
        let actions = [
            action(
                "agents.threads",
                Tier::Official,
                Mode::Global,
                &["ctrl+b", "<leader>t"],
            ),
            action("git.status", Tier::Community, Mode::Global, &["ctrl+g"]),
        ];
        let folder = user(
            "\"agents.threads\" = [\"<leader>t\", \"ctrl+x\"]\n\"git.status\" = []\nleader = \"alt+z\"",
        );
        let map = resolve(&actions, &none(), &folder);
        assert_eq!(
            map.leader, DEFAULT_LEADER,
            "a folder does not move the leader"
        );
        assert_eq!(map.keys_for("agents.threads"), ["ctrl+space t"]);
        assert_eq!(map.keys_for("git.status"), Vec::<String>::new());
        assert_eq!(map.bindings[0].source, Source::Folder);
        assert_eq!(map.problems.len(), 2, "{:?}", map.problems);
        assert!(
            map.problems
                .iter()
                .any(|p| p.contains("ctrl+x") && p.contains("only unbind"))
        );
        assert!(map.problems.iter().any(|p| p.contains("leader")));
    }

    #[test]
    fn reserved_keys_stay_h7s() {
        let actions = [
            action(
                "a.copy",
                Tier::Official,
                Mode::Global,
                &["ctrl+c", "ctrl+c x", "x", "enter", "ctrl+n", "alt+o"],
            ),
            action(
                "a.list",
                Tier::Official,
                Mode::Surface,
                &["j", "enter", "ctrl+w"],
            ),
        ];
        let map = resolve(&actions, &none(), &none());
        assert_eq!(map.keys_for("a.copy"), Vec::<String>::new());
        // In its own surface a plugin has characters and Enter, not ctrl+w.
        assert_eq!(map.keys_for("a.list"), ["j", "enter"]);
        let lost: Vec<_> = map
            .conflicts
            .iter()
            .map(|c| (c.keys.as_str(), c.kept.as_str()))
            .collect();
        assert_eq!(
            lost,
            [
                ("ctrl+c", H7),
                ("ctrl+c x", H7),
                ("x", H7),
                ("enter", H7),
                ("ctrl+n", H7),
                ("alt+o", H7),
                ("ctrl+w", H7)
            ]
        );
    }

    #[test]
    fn conflicts_go_by_tier_then_name_per_mode() {
        let actions = [
            action("zeta.go", Tier::Community, Mode::Global, &["ctrl+g"]),
            action("beta.go", Tier::Community, Mode::Global, &["ctrl+g"]),
            action("alpha.go", Tier::Unverified, Mode::Global, &["ctrl+g"]),
            action("omega.go", Tier::Official, Mode::Global, &["ctrl+g"]),
            // Another mode: no conflict.
            action("alpha.edit", Tier::Unverified, Mode::Composer, &["ctrl+g"]),
        ];
        let map = resolve(&actions, &none(), &none());
        assert_eq!(map.keys_for("omega.go"), ["ctrl+g"]);
        for lost in ["zeta.go", "beta.go", "alpha.go"] {
            assert!(map.keys_for(lost).is_empty(), "{lost}");
        }
        assert_eq!(map.keys_for("alpha.edit"), ["ctrl+g"]);
        let lost: Vec<_> = map
            .conflicts
            .iter()
            .map(|c| (c.lost.as_str(), c.kept.as_str()))
            .collect();
        assert_eq!(
            lost,
            [
                ("beta.go", "omega.go"),
                ("zeta.go", "omega.go"),
                ("alpha.go", "omega.go")
            ]
        );
        // Bindings keep the order the actions came in.
        let ids: Vec<_> = map.bindings.iter().map(|b| b.action.as_str()).collect();
        assert_eq!(
            ids,
            ["zeta.go", "beta.go", "alpha.go", "omega.go", "alpha.edit"]
        );
    }

    #[test]
    fn a_key_that_starts_a_chord_conflicts_with_it() {
        let actions = [
            action("git.menu", Tier::Official, Mode::Global, &["<leader>g"]),
            action(
                "git.status",
                Tier::Community,
                Mode::Global,
                &["<leader>g s"],
            ),
            action(
                "todo.go",
                Tier::Community,
                Mode::Global,
                &["<leader>t d", "<leader>t a"],
            ),
        ];
        let map = resolve(&actions, &none(), &none());
        assert_eq!(map.keys_for("git.status"), Vec::<String>::new());
        assert_eq!(map.conflicts[0].kept, "git.menu");
        // One action's own chords never conflict with each other.
        assert_eq!(
            map.keys_for("todo.go"),
            ["ctrl+space t d", "ctrl+space t a"]
        );
    }

    #[test]
    fn a_user_override_wins_over_a_plugin_default() {
        let actions = [
            action("agents.threads", Tier::Official, Mode::Global, &["ctrl+b"]),
            action("mine.go", Tier::Unverified, Mode::Global, &["ctrl+y"]),
        ];
        let map = resolve(&actions, &user("\"mine.go\" = \"ctrl+b\""), &none());
        assert_eq!(map.keys_for("mine.go"), ["ctrl+b"]);
        assert!(map.keys_for("agents.threads").is_empty());
        assert_eq!(map.conflicts.len(), 1);
        assert_eq!(map.conflicts[0].kept, "mine.go");
        // Losing a default to the user's own choice is no problem.
        assert!(map.problems.is_empty(), "{:?}", map.problems);
    }

    #[test]
    fn a_user_key_that_still_loses_is_a_problem() {
        let actions = [
            action("agents.threads", Tier::Official, Mode::Global, &["ctrl+b"]),
            action("mine.go", Tier::Unverified, Mode::Global, &["ctrl+y"]),
        ];
        let o = user("\"agents.threads\" = \"ctrl+g\"\n\"mine.go\" = [\"ctrl+g\", \"ctrl+c\"]");
        let map = resolve(&actions, &o, &none());
        // Both are the user's: the tier settles it.
        assert_eq!(map.keys_for("agents.threads"), ["ctrl+g"]);
        assert!(map.keys_for("mine.go").is_empty());
        assert_eq!(map.problems.len(), 2, "{:?}", map.problems);
        assert!(map.problems[0].contains("ctrl+g is taken by agents.threads"));
        assert!(map.problems[1].contains("ctrl+c is taken by h7"));
    }

    #[test]
    fn the_bare_leader_is_h7s_in_every_mode() {
        let actions = [
            // Official and first by name, so it would hold the leader.
            action("aaa.lead", Tier::Official, Mode::Global, &["ctrl+space"]),
            action("aaa.pane", Tier::Official, Mode::Surface, &["<leader>"]),
            action(
                "git.status",
                Tier::Community,
                Mode::Global,
                &["<leader>g s"],
            ),
        ];
        let map = resolve(&actions, &none(), &none());
        assert!(map.keys_for("aaa.lead").is_empty());
        assert!(map.keys_for("aaa.pane").is_empty());
        assert_eq!(map.keys_for("git.status"), ["ctrl+space g s"]);
        assert!(map.conflicts.iter().all(|c| c.kept == H7), "{map:?}");
        // A moved leader is reserved, and ctrl+space is free again.
        let map = resolve(&actions, &user("leader = \"alt+k\""), &none());
        assert_eq!(map.keys_for("aaa.lead"), ["ctrl+space"]);
        assert!(map.keys_for("aaa.pane").is_empty());
    }

    #[test]
    fn a_reserved_leader_is_a_problem_and_the_default_stays() {
        let actions = [action(
            "git.status",
            Tier::Community,
            Mode::Global,
            &["<leader>g"],
        )];
        for bad in ["esc", "ctrl+c", "x", "Enter"] {
            let map = resolve(&actions, &user(&format!("leader = \"{bad}\"")), &none());
            assert_eq!(map.leader, DEFAULT_LEADER, "{bad}");
            assert_eq!(map.keys_for("git.status"), ["ctrl+space g"], "{bad}");
            assert_eq!(map.problems.len(), 1, "{bad}: {:?}", map.problems);
            assert!(map.problems[0].contains("leader"), "{:?}", map.problems);
        }
    }

    #[test]
    fn keys_for_an_unknown_action_are_a_problem() {
        let actions = [action(
            "agents.threads",
            Tier::Official,
            Mode::Global,
            &["ctrl+b"],
        )];
        let (mine, folder) = (
            user("\"agents.thread\" = \"ctrl+t\""),
            user("\"git.nope\" = []"),
        );
        let map = resolve(&actions, &mine, &folder);
        assert_eq!(map.keys_for("agents.threads"), ["ctrl+b"]);
        assert!(map.problems.is_empty(), "{:?}", map.problems);
        let ids = actions.iter().map(|a| a.id.clone()).collect();
        let problems = unknown(&ids, &mine, &folder);
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems[0].contains("\"agents.thread\" names no action"));
        assert!(problems[1].contains("folder") && problems[1].contains("git.nope"));
    }

    #[test]
    fn mode_keys_win_over_global_ones_and_fall_back() {
        let actions = [
            action("a.global", Tier::Official, Mode::Global, &["ctrl+e"]),
            action("b.compose", Tier::Official, Mode::Composer, &["ctrl+e"]),
        ];
        let map = resolve(&actions, &none(), &none());
        assert_eq!(
            map.action_at(Mode::Composer, "ctrl+e").unwrap().action,
            "b.compose"
        );
        assert_eq!(
            map.action_at(Mode::Transcript, "ctrl+e").unwrap().action,
            "a.global"
        );
        assert!(map.action_at(Mode::Global, "ctrl+q").is_none());
    }

    #[test]
    fn which_key_lists_the_next_keys() {
        let actions = [
            action(
                "agents.threads",
                Tier::Official,
                Mode::Global,
                &["<leader>t"],
            ),
            action(
                "git.status",
                Tier::Community,
                Mode::Global,
                &["<leader>g s"],
            ),
            action("git.log", Tier::Community, Mode::Global, &["<leader>g l"]),
            action("todo.add", Tier::Community, Mode::Composer, &["<leader>a"]),
        ];
        let map = resolve(&actions, &none(), &none());
        let next = map.next(Mode::Global, "ctrl+space");
        assert_eq!(
            next,
            [
                ("g".to_string(), "+2 keys".to_string()),
                ("t".to_string(), "threads".to_string())
            ]
        );
        assert_eq!(
            map.next(Mode::Global, "ctrl+space g"),
            [
                ("l".to_string(), "log".to_string()),
                ("s".to_string(), "status".to_string())
            ]
        );
        // The composer sees its own keys and the global ones.
        let keys: Vec<_> = map
            .next(Mode::Composer, "ctrl+space")
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(keys, ["a", "g", "t"]);
    }

    #[test]
    fn help_is_generated_from_the_bindings() {
        let actions = [
            action(
                "agents.threads",
                Tier::Official,
                Mode::Global,
                &["ctrl+b", "<leader>t"],
            ),
            action("saver.idle", Tier::Official, Mode::Global, &[]),
        ];
        let map = resolve(&actions, &none(), &none());
        assert_eq!(
            map.help(),
            [("ctrl+b, ctrl+space t".to_string(), "threads".to_string())]
        );
    }

    #[test]
    fn unquoted_ids_and_sub_tables_name_the_action() {
        let dotted = user("agents.threads = \"<leader>t\"\nleader = \"alt+k\"");
        let table = user("[agents]\nthreads = [\"ctrl+b\"]\n[git.diff]\nshow = \"f5\"");
        let actions = [
            action("agents.threads", Tier::Official, Mode::Global, &["f2"]),
            action("git.diff", Tier::Official, Mode::Global, &["f3"]),
        ];
        let map = resolve(&actions, &dotted, &none());
        assert_eq!(map.keys_for("agents.threads"), ["alt+k t"]);
        assert_eq!(table.keys.get("agents.threads").unwrap(), &["ctrl+b"]);
        assert_eq!(table.keys.get("git.diff.show").unwrap(), &["f5"]);
        let map = resolve(&actions, &table, &none());
        assert_eq!(map.keys_for("agents.threads"), ["ctrl+b"]);
        let (_, problems) = Overrides::read(&toml::Value::Table(
            "[agents]\nthreads = 3".parse().unwrap(),
        ));
        assert_eq!(
            problems,
            ["[keys] \"agents.threads\" must be a key or a list of keys"]
        );
    }

    #[test]
    fn esc_after_a_chords_first_key_stays_h7s() {
        let actions = [
            action("git.go", Tier::Official, Mode::Global, &["<leader>g esc"]),
            action(
                "git.pane",
                Tier::Official,
                Mode::Surface,
                &["g alt+esc", "g x", "g ctrl+c"],
            ),
            action("git.user", Tier::Official, Mode::Global, &["f2"]),
            action("git.copy", Tier::Official, Mode::Global, &["f3"]),
        ];
        let toml = "\"git.user\" = \"<leader>u esc\"\n\"git.copy\" = \"<leader>c ctrl+c\"";
        let map = resolve(&actions, &user(toml), &none());
        assert!(map.keys_for("git.go").is_empty());
        assert_eq!(map.keys_for("git.pane"), ["g x"]);
        assert!(map.keys_for("git.user").is_empty());
        assert!(map.keys_for("git.copy").is_empty());
        let lost: Vec<_> = (map.conflicts.iter())
            .map(|c| (c.keys.as_str(), c.kept.as_str()))
            .collect();
        assert_eq!(
            lost,
            [
                ("ctrl+space u esc", H7),
                ("ctrl+space c ctrl+c", H7),
                ("ctrl+space g esc", H7),
                ("g alt+esc", H7),
                ("g ctrl+c", H7)
            ]
        );
        assert_eq!(map.problems.len(), 2, "{:?}", map.problems);
        assert!(map.problems[0].contains("ctrl+space u esc"));
        assert!(map.problems[1].contains("ctrl+space c ctrl+c"));
    }

    #[test]
    fn bad_overrides_are_problems() {
        let table: toml::Table = "leader = 3\n\"a.b\" = 4\n\"c.d\" = [\"ctrl+x\"]"
            .parse()
            .unwrap();
        let (o, problems) = Overrides::read(&toml::Value::Table(table));
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert_eq!(o.keys.len(), 1);
        let actions = [action("c.d", Tier::Official, Mode::Global, &["ctrl+e"])];
        let map = resolve(&actions, &user("\"c.d\" = [\"hyper+x\"]"), &none());
        assert!(map.keys_for("c.d").is_empty());
        assert_eq!(map.problems.len(), 1);
    }
}
