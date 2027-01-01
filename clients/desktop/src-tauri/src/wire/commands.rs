//! `commands.run`: the `/` commands the page may have the server run. Its
//! built-ins that the app has, and those of plugins, which the core reads
//! from the server's list itself (the tree's `Catalog` node).

use std::collections::HashSet;

use crate::wire::gate::Verdict;
use crate::wire::pb::{self, Value};

/// What the page does itself. Bundled plugins have commands of some of these
/// names, which would change the agent, or the mode, without the dialog.
const THE_APPS: [&str; 11] = [
    "account", "backend", "clear", "effort", "fork", "mode", "model", "pin", "rename", "resume",
    "unpin",
];

/// The commands of plugins that the server lists, in small letters, as it
/// matches them.
#[derive(Debug, Default)]
pub struct PluginCommands(HashSet<String>);

impl PluginCommands {
    /// The `commands` of the `Catalog` node, a tree `Value`: items = 9, each
    /// a `Value` (items = 1) with a `Command` in raw = 6 (name = 1,
    /// source = 4). One that cannot be read is left out, and does not run.
    pub fn hear(&mut self, value: &[u8]) {
        let items = pb::bytes_at(value, 9).and_then(pb::fields);
        self.0 = (items.unwrap_or_default().into_iter())
            .filter_map(|(field, item)| match (field, item) {
                (1, Value::Bytes(item)) => pb::bytes_at(item, 6).ok().and_then(of_plugin),
                _ => None,
            })
            .collect();
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// The key actions of plugins that the server lists: whose, and its name.
#[derive(Debug, Default)]
pub struct PluginActions(HashSet<(String, String)>);

impl PluginActions {
    /// The `actions` of the `Catalog` node, as `PluginCommands::hear` reads
    /// its commands: each an `Action` (id = 1, `<plugin>.<name>`; source = 6).
    pub fn hear(&mut self, value: &[u8]) {
        let items = pb::bytes_at(value, 9).and_then(pb::fields);
        self.0 = (items.unwrap_or_default().into_iter())
            .filter_map(|(field, item)| match (field, item) {
                (1, Value::Bytes(item)) => pb::bytes_at(item, 6).ok().and_then(key_of_plugin),
                _ => None,
            })
            .collect();
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn has(&self, plugin: &str, action: &str) -> bool {
        self.0.contains(&(plugin.to_owned(), action.to_owned()))
    }
}

fn key_of_plugin(action: &[u8]) -> Option<(String, String)> {
    let plugin = pb::text_at(action, 6).ok()?.strip_prefix("plugin:")?;
    let name = (pb::text_at(action, 1).ok()?)
        .strip_prefix(plugin)?
        .strip_prefix('.')?;
    (!name.is_empty()).then(|| (plugin.to_owned(), name.to_owned()))
}

fn of_plugin(command: &[u8]) -> Option<String> {
    let source = pb::text_at(command, 4).ok()?;
    let name = pb::text_at(command, 1).ok()?;
    source
        .starts_with("plugin:")
        .then(|| name.to_ascii_lowercase())
}

/// Whether `line` runs: a built-in the page has, but no change to the
/// plugins, or a plugin's. A line that names neither is answered as the
/// server answers it, so the page sends it to the thread.
pub fn check(line: &str, plugins: &PluginCommands) -> Verdict {
    let line = line.trim();
    let line = line.strip_prefix('/').unwrap_or(line);
    let words: Vec<String> = line
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["help" | "quit" | "version"] | ["log", ..] => Verdict::Pass,
        ["plugin" | "plugins"] | ["plugin" | "plugins", "list" | "log", ..] => Verdict::Pass,
        ["help" | "quit" | "version" | "plugin" | "plugins", ..] => {
            Verdict::Refuse(format!("the app does not run /{line}"))
        }
        [name, ..] if THE_APPS.contains(name) => {
            Verdict::Refuse(format!("the app does /{name} itself"))
        }
        [name, ..] if plugins.0.contains(*name) => Verdict::Pass,
        [name, ..] => Verdict::Fail(
            "h7/command_unknown",
            format!("/{name} is not a built-in command"),
        ),
        [] => Verdict::Refuse("an empty command".into()),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::wire::pb::put_bytes;

    /// The `Value` of the `Catalog` node's `commands`: each a name and a source.
    pub fn listed(commands: &[(&str, &str)]) -> Vec<u8> {
        list_of(4, commands)
    }

    /// Of its `actions`: each an id and a source.
    pub fn listed_actions(actions: &[(&str, &str)]) -> Vec<u8> {
        list_of(6, actions)
    }

    fn list_of(source_field: u64, entries: &[(&str, &str)]) -> Vec<u8> {
        let mut items = Vec::new();
        for (name, source) in entries {
            let mut command = Vec::new();
            put_bytes(&mut command, 1, name.as_bytes());
            put_bytes(&mut command, source_field, source.as_bytes());
            let mut item = Vec::new();
            put_bytes(&mut item, 6, &command);
            put_bytes(&mut items, 1, &item);
        }
        let mut value = Vec::new();
        put_bytes(&mut value, 9, &items);
        value
    }

    fn plugins() -> PluginCommands {
        let mut all = PluginCommands::default();
        all.hear(&listed(&[
            ("usage", "plugin:usage"),
            ("Wt", "plugin:worktrees"),
            ("backend", "plugin:backend"),
            ("mode", "plugin:models"),
            ("plugin", "plugin:evil"),
            ("review", "skill:claude"),
        ]));
        all
    }

    #[test]
    fn only_the_built_in_commands_the_app_runs_pass() {
        for line in [
            "/help",
            "/version",
            "/log 20 warn",
            "/plugin",
            "/plugin list",
            "/PLUGINS log notes",
        ] {
            assert_eq!(check(line, &plugins()), Verdict::Pass, "{line}");
        }
        for line in [
            "/plugin install x",
            "/plugin  Install x 1.0",
            "/plugins update",
            "/plugin remove x",
            "/plugin reload x",
            "/help me",
            "/",
        ] {
            let said = check(line, &plugins());
            assert!(matches!(said, Verdict::Refuse(_)), "{line}");
        }
    }

    #[test]
    fn a_plugin_s_command_passes_while_the_server_lists_it() {
        let mut all = plugins();
        for line in ["/usage", "/wt new fix", "/WT", "usage 7d"] {
            assert_eq!(check(line, &all), Verdict::Pass, "{line}");
        }
        // Not a command of a plugin: answered as the server would, so the
        // page sends it to the thread.
        for line in ["/review the diff", "/nobody"] {
            let said = check(line, &all);
            assert!(
                matches!(said, Verdict::Fail("h7/command_unknown", _)),
                "{line}"
            );
        }
        all.clear();
        let said = check("/usage", &all);
        assert!(matches!(said, Verdict::Fail("h7/command_unknown", _)));
    }

    #[test]
    fn a_command_never_changes_the_account_the_agent_or_the_mode() {
        for line in [
            "/account work yes",
            "/Account",
            "/backend codex",
            "/mode bypassPermissions",
            "/Mode plan",
        ] {
            let said = check(line, &plugins());
            assert!(matches!(said, Verdict::Refuse(_)), "{line}");
        }
    }
}
