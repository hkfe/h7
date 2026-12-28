//! The services a schema-3 manifest may declare, with their named scopes
//! and parameters.
//!
//! A hand-written stand-in for the registry that `devtools/apigen`
//! generates from `apis/<service>/service.toml` (plan tasks M0.7 and M1.3);
//! keep it in step with those files until the generated one replaces it.

/// What a parameter holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Param {
    /// Program names, as Exec runs them.
    Programs,
    /// Hosts, by the rules of `contract.md`.
    Hosts,
    /// Paths under `$workspace`, `$data` or `$home`.
    Paths,
    /// Values from a fixed list.
    OneOf(&'static [&'static str]),
    /// Filled from `[tools.<name>]`; never written in `[services]`.
    Tools,
}

/// A named scope: its name, the scopes it implies, and whether declaring
/// it makes the plugin load at start.
pub(crate) type Scope = (&'static str, &'static [&'static str], bool);

/// One service: its key in `[services]`, its name in code, its named
/// scopes and its parameters (`name`, kind, required).
pub(crate) struct Def {
    pub(crate) key: &'static str,
    pub(crate) name: &'static str,
    pub(crate) scopes: &'static [Scope],
    pub(crate) params: &'static [(&'static str, Param, bool)],
}

const fn def(
    key: &'static str,
    name: &'static str,
    scopes: &'static [Scope],
    params: &'static [(&'static str, Param, bool)],
) -> Def {
    Def {
        key,
        name,
        scopes,
        params,
    }
}

pub(crate) const SERVICES: &[Def] = &[
    def(
        "agents",
        "Agents",
        &[("read", &[], false), ("start", &["read"], false)],
        &[],
    ),
    def(
        "approvals",
        "Approvals",
        &[("observe", &[], false), ("narrow", &["observe"], true)],
        &[],
    ),
    def("backends", "Backends", &[("hooks", &[], false)], &[]),
    def(
        "chat",
        "Chat",
        &[("read", &[], false), ("write", &["read"], false)],
        &[],
    ),
    def("clipboard", "Clipboard", &[("read", &[], false)], &[]),
    def("exec", "Exec", &[], &[("programs", Param::Programs, true)]),
    def(
        "fs",
        "Fs",
        &[],
        &[
            ("read", Param::Paths, false),
            ("write", Param::Paths, false),
        ],
    ),
    def(
        "git",
        "Git",
        &[("read", &[], false), ("write", &["read"], false)],
        &[],
    ),
    def(
        "history",
        "History",
        &[("usage", &[], false), ("read", &["usage"], false)],
        &[],
    ),
    def("input", "Input", &[], &[]),
    def("log", "Log", &[], &[]),
    def("model", "Model", &[], &[]),
    def("net", "Net", &[], &[("hosts", Param::Hosts, true)]),
    def("notify", "Notify", &[], &[]),
    def("plugins", "Plugins", &[("manage", &[], false)], &[]),
    def(
        "presence",
        "Presence",
        &[],
        &[("providers", Param::OneOf(&["discord"]), true)],
    ),
    def("prompt", "Prompt", &[], &[]),
    def("secrets", "Secrets", &[], &[]),
    def(
        "sessions",
        "Sessions",
        &[
            ("read", &[], false),
            ("drive", &["read"], false),
            ("swap", &["read"], false),
            ("bypass", &["drive"], false),
        ],
        &[],
    ),
    def("settings", "Settings", &[], &[]),
    def("storage", "Storage", &[], &[]),
    def("tasks", "Tasks", &[], &[]),
    def("theme", "Theme", &[("define", &[], false)], &[]),
    def("tools", "Tools", &[], &[("tools", Param::Tools, true)]),
    def("ui", "UI", &[], &[]),
    def("windows", "Windows", &[("drive", &[], false)], &[]),
    def("workspace", "Workspace", &[], &[]),
];

/// The signals on each service, by its name in code (the `Signal` members
/// of `declare class <Service>` in its `.d.luau`), for `event:` triggers.
pub(crate) const SIGNALS: &[(&str, &[&str])] = &[
    (
        "Agents",
        &["SubagentStarted", "SubagentFinished", "BackgroundEnded"],
    ),
    ("Approvals", &["Requested", "Resolved"]),
    ("Backends", &["Hook"]),
    ("Chat", &["Changed"]),
    (
        "Sessions",
        &[
            "Opened",
            "Closed",
            "UserSent",
            "TurnStarted",
            "TurnEnded",
            "ToolCalled",
            "ToolFinished",
            "TextFinished",
            "ThinkingFinished",
            "Notice",
            "Ended",
        ],
    ),
    ("Settings", &["Changed"]),
    ("Tools", &["Called"]),
    ("Windows", &["Opened", "Closed"]),
];

/// The signals of the service named `name` in code; empty for none.
pub(crate) fn signals(name: &str) -> &'static [&'static str] {
    SIGNALS
        .iter()
        .find(|(n, _)| *n == name)
        .map_or(&[], |(_, s)| s)
}

/// The service with this `[services]` key.
pub(crate) fn by_key(key: &str) -> Option<&'static Def> {
    SERVICES.iter().find(|s| s.key == key)
}

/// The service with this name in code, such as `Sessions`.
pub(crate) fn by_name(name: &str) -> Option<&'static Def> {
    SERVICES.iter().find(|s| s.name == name)
}

impl Def {
    /// `scopes` with every scope they imply, sorted; `Err` names the first
    /// unknown one.
    pub(crate) fn expand(&self, scopes: &[String]) -> Result<Vec<String>, String> {
        let mut out: Vec<String> = Vec::new();
        let mut todo: Vec<String> = scopes.to_vec();
        while let Some(s) = todo.pop() {
            let Some((_, implies, _)) = self.scopes.iter().find(|(n, _, _)| *n == s) else {
                return Err(s);
            };
            if !out.contains(&s) {
                todo.extend(implies.iter().map(|i| (*i).to_string()));
                out.push(s);
            }
        }
        out.sort();
        Ok(out)
    }

    /// Whether any of `scopes` makes the plugin load at start.
    pub(crate) fn eager(&self, scopes: &[String]) -> Option<&'static str> {
        self.scopes
            .iter()
            .find(|(n, _, eager)| *eager && scopes.iter().any(|s| s == n))
            .map(|(n, _, _)| *n)
    }

    pub(crate) fn scope_names(&self) -> Vec<&'static str> {
        self.scopes.iter().map(|(n, _, _)| *n).collect()
    }
}

include!(concat!(env!("OUT_DIR"), "/schema_keys.rs"));

/// Whether `key` is a 0.6 schema service (`server/services/schema`).
pub(crate) fn is_schema_key(key: &str) -> bool {
    SCHEMA_KEYS.binary_search(&key).is_ok()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_names_are_unique_and_implied_scopes_exist() {
        for (i, s) in SERVICES.iter().enumerate() {
            assert!(
                SERVICES[i + 1..]
                    .iter()
                    .all(|o| o.key != s.key && o.name != s.name)
            );
            assert_eq!(s.key, s.name.to_ascii_lowercase());
            for (_, implies, _) in s.scopes {
                for i in *implies {
                    assert!(s.scope_names().contains(i), "{}: {i}", s.key);
                }
            }
        }
        assert_eq!(SERVICES.len(), 27);
        for (name, _) in SIGNALS {
            assert!(by_name(name).is_some(), "{name}");
        }
    }

    #[test]
    fn scopes_expand_transitively() {
        let sessions = by_key("sessions").unwrap();
        assert_eq!(
            sessions.expand(&["bypass".into()]).unwrap(),
            ["bypass", "drive", "read"]
        );
        assert_eq!(sessions.expand(&["fly".into()]).unwrap_err(), "fly");
    }
}
