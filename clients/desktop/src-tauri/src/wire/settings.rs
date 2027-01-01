//! H7's and its plugins' settings on a link. The core reads the
//! server's list itself (the tree's `Catalog` node), so a dialog says what a
//! setting is and what it was, not what the page says of it. Every change
//! waits for the user's yes, but for a few that change only what is drawn
//! or told; one that would turn approvals off is refused.

use std::fmt::Write as _;

use crate::dialogs::Question;
use crate::quote::{inline, quoted};
use crate::wire::modes::{BYPASS, NO_APPROVALS};
use crate::wire::pb::{self, Value};

/// How much a dialog shows of a value, and of a name, in characters.
const ROOM: usize = 1500;
const NAME: usize = 80;

/// What may change without a dialog, by source and id: what is drawn, and
/// when H7 tells the user something. None is a text, runs a program or
/// says where something goes. A new setting is asked about until it is here.
const HARMLESS: &[(&str, &str)] = &[
    ("builtin", "thinking.summary"),
    ("builtin", "motion.reduced"),
    ("plugin:git", "show_counts"),
    ("plugin:git", "show_ahead_behind"),
    ("plugin:groups", "by"),
    ("plugin:notifications", "needs_you"),
    ("plugin:notifications", "needs_you_after_s"),
    ("plugin:notifications", "finished"),
    ("plugin:notifications", "finished_after_s"),
    ("plugin:notifications", "errors"),
    ("plugin:notifications", "limits"),
    ("plugin:status", "done_seconds"),
    ("plugin:working", "every_s"),
];

/// Option kinds (catalog.toml).
const TOGGLE: u64 = 2;
const TEXT: u64 = 3;

/// An `Option` of the catalog, as far as a dialog needs it.
#[derive(Debug, Default, Clone, PartialEq)]
struct Setting {
    id: String,
    label: String,
    kind: u64,
    /// Each choice's value and label.
    choices: Vec<(String, String)>,
    /// The values among them that ask for nothing (`Risk` bypass).
    unguarded: Vec<String>,
    value: String,
    default: String,
    source: String,
    list: bool,
    secret: bool,
}

impl Setting {
    /// id = 1, label = 2, kind = 4, choices = 5 (value = 1, label = 2,
    /// risk = 4), value = 6, default = 7, source = 10, list = 11, secret = 12.
    fn read(buf: &[u8]) -> Result<Setting, pb::Bad> {
        let text = |n| pb::text_at(buf, n).map(str::to_owned);
        let (mut choices, mut unguarded) = (Vec::new(), Vec::new());
        for (field, value) in pb::fields(buf)? {
            if let (5, Value::Bytes(choice)) = (field, value) {
                if pb::uint_at(choice, 4)? >= BYPASS {
                    unguarded.push(pb::text_at(choice, 1)?.to_owned());
                }
                choices.push((
                    pb::text_at(choice, 1)?.to_owned(),
                    pb::text_at(choice, 2)?.to_owned(),
                ));
            }
        }
        Ok(Setting {
            id: text(1)?,
            label: text(2)?,
            kind: pb::uint_at(buf, 4)?,
            choices,
            unguarded,
            value: text(6)?,
            default: text(7)?,
            source: text(10)?,
            list: pb::uint_at(buf, 11)? != 0,
            secret: pb::uint_at(buf, 12)? != 0,
        })
    }

    /// One value in the server's words, and as it is written where they differ.
    fn word(&self, value: &str) -> String {
        if self.kind == TOGGLE {
            return match value {
                "true" => "on".into(),
                "false" => "off".into(),
                other => other.into(),
            };
        }
        match self.choices.iter().find(|(known, _)| known == value) {
            Some((_, label)) if label != value && !label.is_empty() => format!("{label} ({value})"),
            _ => value.into(),
        }
    }

    fn words(&self, value: &str) -> String {
        if self.list {
            let each: Vec<_> = value.split('\n').map(|one| self.word(one)).collect();
            return each.join("\n");
        }
        self.word(value)
    }

    /// `value`, or what holds without one.
    fn says(&self, value: &str) -> String {
        match (value, self.default.as_str()) {
            ("", "") => "nothing".into(),
            ("", default) => format!("its default:\n{}", quoted(&self.words(default), ROOM).text),
            (value, _) => quoted(&self.words(value), ROOM).text,
        }
    }
}

/// The settings the server lists.
#[derive(Debug, Default)]
pub struct Settings(Vec<Setting>);

impl Settings {
    /// The `settings` of the `Catalog` node, a tree `Value`: items = 9, each
    /// a `Value` (items = 1) with an `Option` in raw = 6. One that cannot be
    /// read is left out: it is unknown then, and asked about as such.
    pub fn hear(&mut self, value: &[u8]) {
        let items = pb::bytes_at(value, 9).and_then(pb::fields);
        self.0 = (items.unwrap_or_default().into_iter())
            .filter_map(|(field, item)| match (field, item) {
                (1, Value::Bytes(item)) => pb::bytes_at(item, 6).and_then(Setting::read).ok(),
                _ => None,
            })
            .collect();
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// `catalog.set` of `id` to `value`; empty, its default holds again.
    /// Nothing to ask for one that is harmless.
    pub fn set(&self, id: &str, value: &str) -> Result<Option<Question>, String> {
        let known = self.0.iter().find(|one| one.id == id);
        let after = match (value, known) {
            ("", Some(one)) => one.default.as_str(),
            (value, _) => value,
        };
        let marked = known.is_some_and(|one| {
            let is = |value: &str| one.unguarded.iter().any(|v| v.eq_ignore_ascii_case(value));
            after.split('\n').any(is)
        });
        if marked || after.to_ascii_lowercase().contains(NO_APPROVALS) {
            return Err("the app never sets the mode without approvals".into());
        }
        if known.is_some_and(|one| one.secret) {
            return Err("a secret is stored as one, never as a setting".into());
        }
        if known.is_some_and(|one| {
            one.kind != TEXT && HARMLESS.contains(&(one.source.as_str(), one.id.as_str()))
        }) {
            return Ok(None);
        }
        if quoted(value, ROOM).cut {
            return Err(TOO_LONG.into());
        }
        let text = match known {
            None => format!(
                "H7's list does not have this setting:\n{}\n\nIt would become\n{}",
                quoted(id, NAME).text,
                if value.is_empty() {
                    "nothing".into()
                } else {
                    quoted(value, ROOM).text
                },
            ),
            Some(one) => format!(
                "{}\n{}\n\nIt is now\n{}\n\nIt would become\n{}",
                owner(&one.source),
                quoted(&format!("{} ({})", one.label, one.id), NAME * 2).text,
                one.says(&one.value),
                one.says(value),
            ),
        };
        let was = known.map_or("", |one| one.value.as_str());
        Ok(Some(Question {
            title: "Change this setting?".into(),
            text,
            yes: "Change".into(),
            about: format!("setting {id}\n{was}\n\u{0}{value}"),
        }))
    }

    /// `secrets.set_plugin`: always asked, and the value is nowhere in it.
    pub fn secret(&self, plugin: &str, key: &str, removed: bool) -> Question {
        let source = format!("plugin:{plugin}");
        let known = (self.0.iter()).find(|one| one.secret && one.id == key && one.source == source);
        let mut text = owner(&source);
        let name = match known {
            Some(one) => format!("{} ({key})", one.label),
            None => key.to_owned(),
        };
        let _ = write!(text, "\n{}", quoted(&name, NAME * 2).text);
        if known.is_none() {
            text.push_str("\n\nH7's list does not have this secret.");
        }
        text.push_str(if removed {
            "\n\nWhat is stored for it is removed."
        } else {
            "\n\nWhat you typed replaces what is stored for it. The plugin may \
             send it to the sites its manifest names, and H7 shows it nowhere."
        });
        let (title, yes) = if removed {
            ("Remove this secret?", "Remove")
        } else {
            ("Store this secret?", "Store")
        };
        Question {
            title: title.into(),
            text,
            yes: yes.into(),
            about: format!("secret {plugin}\n{key}\n{removed}"),
        }
    }
}

const TOO_LONG: &str = "this value is more than can be shown whole in a dialog: \
                        change it in the terminal's settings";

/// Whose setting it is.
fn owner(source: &str) -> String {
    match source.strip_prefix("plugin:") {
        Some(plugin) => format!("A setting of the plugin {}", inline(plugin, NAME)),
        None if source == "builtin" => "A setting of H7".into(),
        None => format!("A setting of {}", inline(source, NAME)),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::wire::pb::{put_bytes, put_uint};

    /// An `Option` as the catalog encodes it: id, label, kind, value,
    /// default, source; then its choices.
    pub fn option(
        [id, label, value, default, source]: [&str; 5],
        kind: u64,
        choices: &[&str],
        flags: [bool; 2],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        for (n, text) in [(1, id), (2, label), (6, value), (7, default), (10, source)] {
            put_bytes(&mut out, n, text.as_bytes());
        }
        put_uint(&mut out, 4, kind);
        for choice in choices {
            let mut one = Vec::new();
            put_bytes(&mut one, 1, choice.as_bytes());
            put_bytes(&mut one, 2, choice.to_uppercase().as_bytes());
            put_bytes(&mut out, 5, &one);
        }
        put_uint(&mut out, 11, u64::from(flags[0]));
        put_uint(&mut out, 12, u64::from(flags[1]));
        out
    }

    /// The `Value` of the `Catalog` node's `settings`.
    pub fn listed(options: &[Vec<u8>]) -> Vec<u8> {
        let mut items = Vec::new();
        for option in options {
            let mut item = Vec::new();
            put_bytes(&mut item, 6, option);
            put_bytes(&mut items, 1, &item);
        }
        let mut value = Vec::new();
        put_bytes(&mut value, 9, &items);
        value
    }

    fn settings() -> Settings {
        let mut all = Settings::default();
        all.hear(&listed(&[
            option(
                ["motion.reduced", "Reduced motion", "", "false", "builtin"],
                TOGGLE,
                &[],
                [false; 2],
            ),
            option(
                ["by", "Group threads by", "", "repo", "plugin:other"],
                1,
                &["repo", "none"],
                [false; 2],
            ),
            option(
                [
                    "show_title",
                    "Show the chat's name",
                    "",
                    "false",
                    "plugin:discord",
                ],
                TOGGLE,
                &[],
                [false; 2],
            ),
            option(
                [
                    "deny",
                    "Deny",
                    "Bash(rm *)\nWrite(**/.env)",
                    "",
                    "plugin:approvals",
                ],
                TEXT,
                &[],
                [true, false],
            ),
            option(
                [
                    "agent_mode",
                    "Agent permission mode",
                    "default",
                    "bypassPermissions",
                    "plugin:dispatch",
                ],
                1,
                &["bypassPermissions", "acceptEdits", "default"],
                [false; 2],
            ),
            option(
                ["token", "Token", "", "", "plugin:chat"],
                TEXT,
                &[],
                [false, true],
            ),
        ]));
        all
    }

    #[test]
    fn only_what_is_known_to_be_harmless_passes() {
        let all = settings();
        assert_eq!(all.set("motion.reduced", "true").unwrap().map(|_| ()), None);
        assert_eq!(all.set("motion.reduced", "").unwrap().map(|_| ()), None);
        // The same id of another plugin, one that sends more, and one unknown.
        for (id, value) in [
            ("by", "none"),
            ("show_title", "true"),
            ("agent_mode", "acceptEdits"),
            ("made.up", "1"),
        ] {
            assert!(all.set(id, value).unwrap().is_some(), "{id}");
        }
        // Before the list came, nothing is known.
        assert!(
            Settings::default()
                .set("motion.reduced", "true")
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn a_dialog_says_whose_setting_it_is_what_it_was_and_what_it_becomes() {
        let all = settings();
        let text = |id: &str, value: &str| all.set(id, value).unwrap().unwrap().text;
        assert_eq!(
            text("show_title", "true"),
            "A setting of the plugin discord\n│ Show the chat's name (show_title)\n\n\
             It is now\nits default:\n│ off\n\nIt would become\n│ on"
        );
        assert_eq!(
            text("deny", ""),
            "A setting of the plugin approvals\n│ Deny (deny)\n\n\
             It is now\n│ Bash(rm *)\n│ Write(**/.env)\n\nIt would become\nnothing"
        );
        assert!(text("by", "none").ends_with("│ NONE (none)"));
        assert!(text("made.up", "x").starts_with("H7's list does not have this setting"));
        // A yes holds for this change alone, and from this value.
        let about =
            |all: &Settings, id: &str, value: &str| all.set(id, value).unwrap().unwrap().about;
        assert_ne!(about(&all, "deny", "a"), about(&all, "deny", "b"));
        assert_ne!(
            about(&all, "deny", "a"),
            about(&Settings::default(), "deny", "a")
        );
    }

    #[test]
    fn the_mode_without_approvals_and_a_value_not_shown_whole_are_refused() {
        let all = settings();
        for value in [
            "bypassPermissions",
            "BYPASSPERMISSIONS",
            "default\nbypassPermissions",
        ] {
            assert!(all.set("agent_mode", value).is_err());
            assert!(all.set("made.up", value).is_err());
        }
        // Its default is that mode.
        assert!(all.set("agent_mode", "").is_err());
        assert!(all.set("deny", &"x".repeat(ROOM + 1)).is_err());
        assert!(all.set("token", "s3cret").is_err());
    }

    #[test]
    fn a_secret_is_always_asked_about_by_its_name() {
        let all = settings();
        let asked = all.secret("chat", "token", false);
        assert!(asked.text.contains("the plugin chat\n│ Token (token)"));
        assert!(!asked.text.contains("does not have"));
        assert_eq!(all.secret("chat", "token", true).yes, "Remove");
        assert!(
            all.secret("other", "token", false)
                .text
                .contains("does not have this secret")
        );
    }
}
