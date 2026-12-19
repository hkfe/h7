//! The scenario format: a TOML file of steps run against a fresh server.
//!
//! ```toml
//! name = "open-send"
//! fake_claude = "text.jsonl"          # what claude replays in $WORK
//! clients = ["a"]
//!
//! [[step]]
//! send = { type = "session.open", cwd = "$WORK" }
//! expect = { type = "ok", result = { session = { cwd = "*" } } }
//! save = { sid = "result.session.session_id" }
//!
//! [[step]]
//! send = { type = "session.send", session_id = "$sid", text = "hi" }
//!
//! [[step]]
//! expect = { type = "event", event = { kind = "turn_ended" } }
//! ```
//!
//! See `devtools/h7-qa/README.md` for every field.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub name: String,
    /// A fixture claude replays in `$WORK` (`text.jsonl`): from
    /// `qa/fixtures`, h7-claude's test fixtures, or a path next to the
    /// scenario. Default `text.jsonl`.
    #[serde(default)]
    pub fake_claude: Option<String>,
    /// Stored chats Claude has for `$WORK`: chat id to a fixture of the
    /// chat's JSONL (`$WORK` in it becomes the folder).
    #[serde(default)]
    pub chats: BTreeMap<String, String>,
    /// The clients, by name; each connects and says hello before the
    /// first step (see [`ClientSpec`]).
    #[serde(default = "one_client")]
    pub clients: Vec<String>,
    #[serde(default)]
    pub client: BTreeMap<String, ClientSpec>,
    /// More of the server's `config.toml`. It may not set `claude` or
    /// `discord`: QA runs only fake-claude, and never a real Discord.
    #[serde(default)]
    pub config: Option<toml::Table>,
    /// Environment variables for the server (`H7_PLUGIN_BUDGET_MS`).
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Plugin files for `<home>/scripts`: file name to its code.
    #[serde(default)]
    pub scripts: BTreeMap<String, String>,
    #[serde(rename = "step", default)]
    pub steps: Vec<Step>,
    #[serde(default)]
    pub assert: Asserts,
}

fn one_client() -> Vec<String> {
    vec!["a".into()]
}

/// How one client connects.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientSpec {
    /// Say no hello: the scenario sends its own.
    #[serde(default)]
    pub no_hello: bool,
    /// The only protocol its hello speaks, as an older or newer client
    /// would (default: this build's range, with a declaration).
    #[serde(default)]
    pub protocol: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// The client the step is for (default: the first).
    #[serde(default)]
    pub client: Option<String>,
    /// A request: `id` is added, and the step waits for its reply.
    #[serde(default)]
    pub send: Option<Value>,
    /// A line sent as it is, with no id and no wait for a reply.
    #[serde(default)]
    pub send_raw: Option<String>,
    /// A JSON subset (see `matcher`). After a `send`, a reply-shaped one
    /// (`ok`, `error`, `hello_ok`, or no `type`) is matched against that
    /// request's reply only; any other type, and an `expect` without a
    /// `send`, is the next message of the client that matches, after
    /// what earlier steps matched.
    #[serde(default)]
    pub expect: Option<Value>,
    /// Dotted paths that must not be in the matched message.
    #[serde(default)]
    pub expect_absent: Vec<String>,
    /// The client's connection closes (the server ends it).
    #[serde(default)]
    pub expect_closed: bool,
    /// A JSON subset of a tap record (`kind`, `conn`, `client_kind`,
    /// `session`, `body`): the next `tap` message of this client whose
    /// record matches, as `expect = { type = "tap", record = ... }`
    /// would. The client must have sent `debug.tap` first.
    #[serde(default)]
    pub expect_tap: Option<Value>,
    /// How long to wait, in milliseconds (default 5000).
    #[serde(default)]
    pub within_ms: Option<u64>,
    /// Values to keep from the matched message: name to dotted path.
    #[serde(default)]
    pub save: BTreeMap<String, String>,
    #[serde(default)]
    pub sleep_ms: Option<u64>,
    /// Stop the server (`server.stop`) and start it again on the same
    /// home; every client connects again and says hello.
    #[serde(default)]
    pub restart_server: bool,
    /// The client's connection closes.
    #[serde(default)]
    pub disconnect: bool,
    /// The client connects again (and says hello, unless `no_hello`).
    #[serde(default)]
    pub reconnect: bool,
}

/// What must hold once every step ran.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asserts {
    /// No client ever got a message matching one of these.
    #[serde(default)]
    pub never: Vec<Value>,
}

impl Scenario {
    /// Reads and checks a scenario file.
    pub fn load(path: &Path) -> Result<Scenario, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Scenario::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Scenario, String> {
        let scenario: Scenario = toml::from_str(text).map_err(|e| e.to_string())?;
        scenario.check()?;
        Ok(scenario)
    }

    fn check(&self) -> Result<(), String> {
        if let Some(config) = &self.config {
            for key in ["claude", "discord"] {
                if config.contains_key(key) {
                    return Err(format!(
                        "config may not set `{key}`: QA runs fake-claude, with no Discord"
                    ));
                }
            }
            // Nor anything else that names claude: a plugin grant
            // `run:claude` would run the real one from PATH.
            if mentions_claude(&toml::Value::Table(config.clone())) {
                return Err("config may not mention claude: QA runs fake-claude only".into());
            }
        }
        for name in self.scripts.keys() {
            // A file, or a file in a plugin folder: `hi.luau`, `hi/plugin.toml`.
            let parts: Vec<&str> = name.split('/').collect();
            if parts.len() > 2 || !parts.iter().all(|p| plain_name(p)) {
                return Err(format!(
                    "scripts: {name:?} is not a plain file name (a-z 0-9 . _ -), or one in a plugin folder"
                ));
            }
        }
        for (id, fixture) in &self.chats {
            if !plain_name(id) {
                return Err(format!("chats: {id:?} is not a plain id (a-z 0-9 . _ -)"));
            }
            if !relative(fixture) {
                return Err(format!("chats.{id}: {fixture:?} is not a relative path"));
            }
        }
        if let Some(fixture) = &self.fake_claude
            && !relative(fixture)
        {
            return Err(format!("fake_claude: {fixture:?} is not a relative path"));
        }
        for name in self.client.keys() {
            if !self.clients.contains(name) {
                return Err(format!("[client.{name}] is not in clients"));
            }
        }
        for (i, step) in self.steps.iter().enumerate() {
            let n = i + 1;
            if let Some(tap) = &step.expect_tap {
                if !tap.is_object() {
                    return Err(format!("step {n}: expect_tap is a table"));
                }
                let acts = step.send.is_some()
                    || step.send_raw.is_some()
                    || step.sleep_ms.is_some()
                    || step.restart_server
                    || step.disconnect
                    || step.reconnect
                    || step.expect_closed;
                if step.expect.is_some() || acts {
                    return Err(format!(
                        "step {n}: expect_tap goes alone, with no expect and no action"
                    ));
                }
            }
            if let Some(name) = &step.client
                && !self.clients.contains(name)
            {
                return Err(format!("step {n}: no client {name}"));
            }
            let actions = [
                step.send.is_some(),
                step.send_raw.is_some(),
                step.sleep_ms.is_some(),
                step.restart_server,
                step.disconnect,
                step.reconnect,
            ];
            if actions.iter().filter(|a| **a).count() > 1 {
                return Err(format!(
                    "step {n}: one of send, send_raw, sleep_ms, restart_server, disconnect, reconnect"
                ));
            }
            if step.send.as_ref().is_some_and(|s| !s.is_object()) {
                return Err(format!("step {n}: send is a table"));
            }
            if !step.save.is_empty() && Scenario::expected(step).is_none() && step.send.is_none() {
                return Err(format!("step {n}: save needs a send or an expect"));
            }
            if !step.expect_absent.is_empty()
                && Scenario::expected(step).is_none()
                && step.send.is_none()
            {
                return Err(format!("step {n}: expect_absent needs a send or an expect"));
            }
        }
        if self.clients.is_empty() {
            return Err("a scenario needs a client".into());
        }
        Ok(())
    }

    /// What a step expects: its `expect`, or its `expect_tap` as the
    /// `tap` message it stands for.
    pub fn expected(step: &Step) -> Option<Value> {
        step.expect.clone().or_else(|| {
            (step.expect_tap.clone())
                .map(|record| serde_json::json!({"type": "tap", "record": record}))
        })
    }

    /// The client a step is for.
    pub fn client_of<'a>(&'a self, step: &'a Step) -> &'a str {
        step.client.as_deref().unwrap_or(&self.clients[0])
    }
}

/// The `.toml` files under each of `paths` (a file is itself), sorted.
pub fn files(paths: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let mut found = Vec::new();
    for path in paths {
        if path.is_dir() {
            walk(path, &mut found).map_err(|e| format!("{}: {e}", path.display()))?;
        } else if path.is_file() {
            found.push(path.clone());
        } else {
            return Err(format!("{}: no such file or folder", path.display()));
        }
    }
    found.sort();
    Ok(found)
}

fn walk(dir: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            walk(&path, found)?;
        } else if path.extension().is_some_and(|e| e == "toml") {
            found.push(path);
        }
    }
    Ok(())
}

/// A single file name: ASCII letters, digits, `.`, `_` and `-`, not
/// starting with `.`.
pub fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name.len() <= 128
        && (name.chars()).all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// A relative path that stays below where it starts.
pub fn relative(path: &str) -> bool {
    let path = Path::new(path);
    !path.as_os_str().is_empty()
        && (path.components()).all(|c| matches!(c, std::path::Component::Normal(_)))
}

/// Whether a TOML value says `claude` anywhere, in a key or a string.
fn mentions_claude(value: &toml::Value) -> bool {
    let says = |text: &str| text.to_ascii_lowercase().contains("claude");
    match value {
        toml::Value::String(s) => says(s),
        toml::Value::Array(items) => items.iter().any(mentions_claude),
        toml::Value::Table(table) => table.iter().any(|(k, v)| says(k) || mentions_claude(v)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn a_small_scenario_parses() {
        let scenario = Scenario::parse(
            r#"
name = "x"
[[step]]
send = { type = "sessions.list" }
expect = { type = "ok" }
"#,
        )
        .unwrap();
        assert_eq!(scenario.clients, ["a"]);
        assert_eq!(scenario.steps.len(), 1);
    }

    #[test]
    fn a_config_setting_claude_or_discord_is_refused() {
        for table in [
            "claude = \"/bin/claude\"",
            "[config.discord]\nenabled = true",
        ] {
            let text = if table.starts_with('[') {
                format!("name = \"x\"\n{table}\n")
            } else {
                format!("name = \"x\"\n[config]\n{table}\n")
            };
            let error = Scenario::parse(&text).unwrap_err();
            assert!(error.contains("may not set"), "{error}");
        }
    }

    #[test]
    fn nothing_may_reach_outside_the_sandbox() {
        let refused = [
            (
                "[config.plugins.allowed]\nrunner = [\"run:claude\"]\n",
                "mention claude",
            ),
            ("[scripts]\n\"../config.toml\" = \"\"\n", "plain file name"),
            ("[scripts]\n\"a/b/c.luau\" = \"\"\n", "plain file name"),
            ("[scripts]\n\"/etc/x.luau\" = \"\"\n", "plain file name"),
            ("[chats]\n\"../x\" = \"stored-chat.jsonl\"\n", "plain id"),
            ("[chats]\nc1 = \"../../secret.jsonl\"\n", "relative path"),
            (
                "fake_claude = \"/home/me/.claude/x.jsonl\"\n",
                "relative path",
            ),
        ];
        for (part, why) in refused {
            let text = format!("name = \"x\"\nclients = [\"a\"]\n{part}");
            let error = Scenario::parse(&text).unwrap_err();
            assert!(error.contains(why), "{part}: {error}");
        }
        let fine = "name = \"x\"\nclients = [\"a\"]\n[scripts]\n\"hi.luau\" = \"\"\n";
        Scenario::parse(fine).unwrap();
    }

    #[test]
    fn expect_tap_stands_for_a_tap_message_and_unknown_fields_are_refused() {
        let tap = "name = \"x\"\n[[step]]\nexpect_tap = { kind = \"life\", body = { event = \"hello\" } }\n";
        let scenario = Scenario::parse(tap).unwrap();
        assert_eq!(
            Scenario::expected(&scenario.steps[0]),
            Some(
                serde_json::json!({"type": "tap", "record": {"kind": "life", "body": {"event": "hello"}}})
            )
        );
        let with_send =
            "name = \"x\"\n[[step]]\nsend = { type = \"x\" }\nexpect_tap = { kind = \"life\" }\n";
        assert!(Scenario::parse(with_send).unwrap_err().contains("alone"));
        let not_table = "name = \"x\"\n[[step]]\nexpect_tap = 3\n";
        assert!(Scenario::parse(not_table).unwrap_err().contains("table"));
        let unknown = "name = \"x\"\n[[step]]\nsned = { type = \"x\" }\n";
        assert!(Scenario::parse(unknown).is_err());
    }

    #[test]
    fn every_file_under_protocol_and_qa_parses() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let paths = [root.join("protocol/conformance"), root.join("qa/scenarios")];
        let files = files(&paths).unwrap();
        assert!(files.len() >= 2, "{files:?}");
        for file in files {
            Scenario::load(&file).unwrap();
        }
    }
}
