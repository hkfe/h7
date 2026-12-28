//! The plugins and scripts of the user's own: which commands are theirs,
//! and the one yes each needs before the page may use it.
//!
//! What a command or a button of such a plugin does, the gate cannot know:
//! all that the plugin was allowed when it was installed, bypass mode too.
//! The page could do it without the user, so the first time the system
//! asks, and the yes is for that plugin until the app is closed. H7's own
//! plugins are read one by one instead: `settings::command` and `floats`
//! say what of them passes, and no yes adds to that.

use std::collections::HashMap;

use serde_json::Value;

use super::text::{FOLDER, quoted};
use super::{Asked, Refusal, Ruling};
use crate::dialogs::Question;

/// H7's own plugins, as in `plugins/registry.toml` and the page's
/// `state/plugins.ts`.
const H7S: [&str; 22] = [
    "agents",
    "approvals",
    "autotitle",
    "backend",
    "chats",
    "discord",
    "dispatch",
    "fork",
    "git",
    "groups",
    "manager",
    "models",
    "motion",
    "notifications",
    "saver",
    "status",
    "telemetry",
    "themes",
    "thinking",
    "usage",
    "working",
    "worktrees",
];

/// The longest text after such a command: it may have several lines.
const MAX_ARGS: usize = 16 * 1024;

/// Whether `plugin` has the name of one of H7's: it is then held to what
/// those may do.
pub(super) fn is_h7s(plugin: &str) -> bool {
    H7S.contains(&plugin)
}

/// Whose each command is, by the server's last `commands.list`.
#[derive(Default)]
pub(super) struct Commands {
    owners: HashMap<String, String>,
}

impl Commands {
    /// Learns from a message of the server; `answers` is the request it
    /// answers, if any.
    pub(super) fn heard(&mut self, message: &Value, answers: Option<&Asked>) {
        if answers != Some(&Asked::Commands) || message["type"] != "ok" {
            return;
        }
        let list = message["result"]["commands"].as_array();
        // The one of a name that runs, if H7 runs it: the others are Claude's.
        let runs = |c: &&Value| c["runs"] == true && c["source"] == "script";
        self.owners = (list.into_iter().flatten().filter(runs))
            .filter_map(|c| {
                // `notes/src/init.luau`, or `notes.luau` of a script alone.
                let owner = c["detail"].as_str()?.split(['/', '\\']).next()?;
                Some((c["name"].as_str()?.to_owned(), owner.to_owned()))
            })
            .collect();
    }

    /// The plugin or script of the user's own that `/name` is of.
    pub(super) fn own(&self, name: &str) -> Option<&str> {
        let owner = self.owners.get(name)?;
        (!owner.is_empty() && !is_h7s(owner)).then_some(owner)
    }
}

/// What may follow a command of the user's own: any text, over lines too.
pub(super) fn arguments(args: &str) -> Ruling {
    let odd = |c: char| c.is_control() && !matches!(c, '\n' | '\t');
    if args.len() > MAX_ARGS || args.contains(odd) {
        return Err(Refusal::forbidden(format!(
            "a command takes a text of at most {MAX_ARGS} bytes"
        )));
    }
    Ok(None)
}

/// Asked before the page first uses `plugin`; `wants` is what for.
pub(super) fn question(plugin: &str, wants: &str) -> Ruling {
    let name = quoted(plugin, FOLDER);
    if name.cut {
        return Err(Refusal::forbidden(
            "the plugin's name is too long for the system's dialog to show whole",
        ));
    }
    Ok(Some(Question {
        title: "Use a plugin that is not H7's own?".into(),
        text: format!(
            "{}\n\n{wants}\n\n\
             From this window it can then do all that it was allowed when it was \
             installed, in every thread. That may be to run programs, to change \
             files, or to turn approvals off. \
             You are asked this once for this plugin, until H7 is closed.",
            name.text
        ),
        yes: "Use it".into(),
        about: format!("plugin {plugin:?}"),
    }))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::json;

    use super::*;

    #[test]
    fn h7_s_own_plugins_are_those_of_the_registry() {
        let registry = include_str!("../../../../../plugins/registry.toml");
        let mut names: Vec<&str> = Vec::new();
        for part in registry.split("\n[plugins.").skip(1) {
            if part.contains("tier = \"official\"") {
                names.push(part.split(']').next().unwrap());
            }
        }
        names.sort_unstable();
        assert_eq!(names, H7S);
    }

    #[test]
    fn a_command_is_whose_the_last_list_says() {
        let list = |commands: Value| json!({"type":"ok","id":1,"result":{"commands":commands}});
        let script = |name: &str, detail: &str| json!({"name":name,"description":"","source":"script","detail":detail,"runs":true});
        let mut shadowed = script("hidden", "notes/src/init.luau");
        shadowed["runs"] = json!(false);
        let mut commands = Commands::default();
        let first = list(json!([
            script("note", "notes/src/init.luau"),
            script("win", "notes\\init.luau"),
            script("one", "one.luau"),
            script("model", "models/src/init.luau"),
            script("pin", "mine/src/init.luau"),
            script("none", ""),
            {"name":"plugin","source":"h7","runs":true},
            {"name":"tidy","source":"user","detail":"notes","runs":true},
            shadowed,
        ]));
        // An answer to something else is no list.
        commands.heard(&first, Some(&Asked::Other));
        commands.heard(&first, None);
        assert_eq!(commands.own("note"), None);
        commands.heard(&first, Some(&Asked::Commands));
        for (name, owner) in [
            ("note", "notes"),
            ("win", "notes"),
            ("one", "one.luau"),
            ("pin", "mine"),
        ] {
            assert_eq!(commands.own(name), Some(owner));
        }
        for name in ["model", "none", "plugin", "tidy", "hidden", "Note", ""] {
            assert_eq!(commands.own(name), None, "{name}");
        }
        commands.heard(&list(json!([])), Some(&Asked::Commands));
        assert_eq!(commands.own("note"), None);
    }

    #[test]
    fn the_question_names_the_plugin_and_can_be_read() {
        let asks = |name: &str| question(name, "It is to run its command /x.");
        let one = asks("no\u{202e}tes").unwrap().unwrap();
        assert!(one.text.starts_with("│ no<U+202E>tes\n"), "{}", one.text);
        assert!(!one.text.contains("  "), "{}", one.text);
        assert_ne!(one.about, asks("notes").unwrap().unwrap().about);
        assert!(one.readable().is_some());
        assert!(asks(&"x".repeat(FOLDER + 1)).is_err());
    }

    #[test]
    fn a_text_after_it_may_have_lines_but_no_escapes() {
        assert_eq!(arguments("a\n\tb"), Ok(None));
        for bad in ["a\u{1b}[2J", "a\0", "a\r", &"x".repeat(MAX_ARGS + 1)] {
            assert!(arguments(bad).is_err(), "{bad:.20}");
        }
    }
}
