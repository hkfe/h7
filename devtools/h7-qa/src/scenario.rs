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

use h7_protocol::ClientKind;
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
    /// Git repositories made in `$WORK` (`${WORK}/<name>`), by name (see
    /// [`Repo`]).
    #[serde(default)]
    pub repos: BTreeMap<String, Repo>,
    /// The clients, by name; each connects and says hello before the
    /// first step (see [`ClientSpec`]).
    #[serde(default = "one_client")]
    pub clients: Vec<String>,
    #[serde(default)]
    pub client: BTreeMap<String, ClientSpec>,
    /// More of the server's `config.toml`. It may not set `claude`,
    /// `discord`, or a `program` or `command` of `[backends]`, nor enable
    /// a backend with no fake: QA runs only fake-claude (Codex too), and
    /// never a real Discord.
    #[serde(default)]
    pub config: Option<toml::Table>,
    /// Environment variables for the server (`H7_PLUGIN_BUDGET_MS`).
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Plugin files for `<home>/scripts`: file name to its code.
    #[serde(default)]
    pub scripts: BTreeMap<String, String>,
    /// Trust `$WORK` as `/trust` would, before the server starts: an
    /// agent other than Claude Code (Codex, ACP) starts only in a folder
    /// the user trusted.
    #[serde(default)]
    pub trust_work: bool,
    #[serde(rename = "step", default)]
    pub steps: Vec<Step>,
    #[serde(default)]
    pub assert: Asserts,
}

fn one_client() -> Vec<String> {
    vec!["a".into()]
}

/// A git repository with no commits, on `branch`. fake-claude replays
/// `fake_claude` there (default: the scenario's fixture).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Repo {
    pub branch: String,
    #[serde(default)]
    pub fake_claude: Option<String>,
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
    /// The kind of client its hello says: `qa` by default; `tui`, `web`,
    /// `desktop` or `mobile` for a window, which counts among a thread's
    /// `attached_clients` and takes the server's start-up warnings.
    #[serde(default)]
    pub kind: Option<ClientKind>,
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
    /// With `send`: send it and go on at once, naming the request; a
    /// later `await` step takes its reply. Other steps run meanwhile.
    #[serde(default, rename = "as")]
    pub send_as: Option<String>,
    /// With `send`: sent right after the step before, as a window sends
    /// two requests at once. A golden capture does not wait for quiet
    /// clients between them, and what comes after belongs to that step.
    #[serde(default)]
    pub together: bool,
    /// The reply to the request an earlier step named with `as` (sent by
    /// the same client), as it came, even before steps in between: a
    /// reply-shaped `expect` is matched against it, and an error fails
    /// the step unless it expects one.
    #[serde(default, rename = "await")]
    pub await_reply: Option<String>,
    /// With `await`: that reply came before the reply to this named
    /// request, which may not have come yet.
    #[serde(default)]
    pub before: Option<String>,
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
        // Names that differ only in case are one file on Windows and macOS.
        for (what, names) in [
            ("scripts", self.scripts.keys().collect::<Vec<_>>()),
            ("repos", self.repos.keys().collect()),
            ("chats", self.chats.keys().collect()),
        ] {
            let mut folded = std::collections::BTreeSet::new();
            for name in names {
                if !folded.insert(name.to_ascii_lowercase()) {
                    return Err(format!(
                        "{what}: {name:?} differs from another only in case"
                    ));
                }
            }
        }
        // A plugin folder too: `Widget/init.luau` and `widget/plugin.toml`
        // are two folders on Linux, one elsewhere; `Widget.luau` and
        // `widget.luau/init.luau` a file and a folder of one name.
        let mut tops: BTreeMap<String, (&str, bool)> = BTreeMap::new();
        for name in self.scripts.keys() {
            let top = match name.split_once('/') {
                Some((folder, _)) => (folder, true),
                None => (name.as_str(), false),
            };
            match tops.insert(top.0.to_ascii_lowercase(), top) {
                Some(other) if other != top => {
                    let what = |(name, folder): (&str, bool)| {
                        format!("{} {name:?}", if folder { "folder" } else { "file" })
                    };
                    return Err(format!(
                        "scripts: {} and {} differ only in case, or not at all",
                        what(top),
                        what(other)
                    ));
                }
                _ => {}
            }
        }
        for name in self.scripts.keys() {
            // A file, or a file in a plugin folder or its `src` (a plugin
            // API v2 one): `hi.luau`, `hi/plugin.toml`, `hi/src/init.luau`.
            let parts: Vec<&str> = name.split('/').collect();
            let fits = parts.len() <= 2 || (parts.len() == 3 && parts[1] == "src");
            if !fits || !parts.iter().all(|p| plain_name(p)) {
                return Err(format!(
                    "scripts: {name:?} is not a plain file name (a-z 0-9 . _ -), or one in a plugin folder or its src"
                ));
            }
        }
        for (name, repo) in &self.repos {
            if !plain_name(name) {
                return Err(format!(
                    "repos: {name:?} is not a plain name (a-z 0-9 . _ -)"
                ));
            }
            let branch = &repo.branch;
            if !relative(branch) || branch.contains('\\') {
                return Err(format!("repos.{name}: {branch:?} is not a branch name"));
            }
            if let Some(fixture) = &repo.fake_claude
                && !relative(fixture)
            {
                return Err(format!("repos.{name}: {fixture:?} is not a relative path"));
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
        for (name, spec) in &self.client {
            if !self.clients.contains(name) {
                return Err(format!("[client.{name}] is not in clients"));
            }
            if spec.kind == Some(ClientKind::Other) {
                return Err(format!("client.{name}: kind is not one this build knows"));
            }
            // An older protocol's hello has no declaration: no kind.
            if spec.kind.is_some() && (spec.protocol.is_some() || spec.no_hello) {
                return Err(format!(
                    "client.{name}: kind goes with this build's hello, not protocol or no_hello"
                ));
            }
        }
        if self.clients.is_empty() {
            return Err("a scenario needs a client".into());
        }
        // Request names (`as`) and the client that sent each.
        let mut named: BTreeMap<&str, &str> = BTreeMap::new();
        for (i, step) in self.steps.iter().enumerate() {
            let n = i + 1;
            let client = self.client_of(step);
            if let Some(name) = &step.send_as {
                if step.send.is_none() {
                    return Err(format!("step {n}: as names a send"));
                }
                if !plain_name(name) {
                    return Err(format!("step {n}: as {name:?} is not a plain name"));
                }
                if step.expect.is_some() || !step.save.is_empty() || !step.expect_absent.is_empty()
                {
                    return Err(format!(
                        "step {n}: expect, save and expect_absent go on the await step"
                    ));
                }
                if named.insert(name, client).is_some() {
                    return Err(format!("step {n}: as {name:?} is taken"));
                }
            }
            if step.together && (step.send.is_none() || n == 1) {
                return Err(format!(
                    "step {n}: together goes with a send after another step"
                ));
            }
            if let Some(name) = &step.await_reply {
                match named.get(name.as_str()) {
                    None => return Err(format!("step {n}: await {name:?}: no earlier as")),
                    Some(by) if *by != client => {
                        return Err(format!("step {n}: await {name:?}: client {by} sent it"));
                    }
                    Some(_) => {}
                }
                if step
                    .expect
                    .as_ref()
                    .is_some_and(|e| !crate::runner::is_reply_shape(e))
                {
                    return Err(format!("step {n}: await expects a reply (ok or error)"));
                }
            }
            if let Some(other) = &step.before {
                if step.await_reply.is_none() {
                    return Err(format!("step {n}: before goes with await"));
                }
                if Some(other) == step.await_reply.as_ref() {
                    return Err(format!("step {n}: before names the awaited request"));
                }
                if named.get(other.as_str()) != Some(&client) {
                    return Err(format!(
                        "step {n}: before {other:?}: no earlier as of this client"
                    ));
                }
            }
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
                    || step.await_reply.is_some()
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
                step.await_reply.is_some(),
            ];
            if actions.iter().filter(|a| **a).count() > 1 {
                return Err(format!(
                    "step {n}: one of send, send_raw, sleep_ms, restart_server, disconnect, reconnect, await"
                ));
            }
            if step.send.as_ref().is_some_and(|s| !s.is_object()) {
                return Err(format!("step {n}: send is a table"));
            }
            let replied = step.send.is_some() || step.await_reply.is_some();
            if !step.save.is_empty() && Scenario::expected(step).is_none() && !replied {
                return Err(format!("step {n}: save needs a send or an expect"));
            }
            if !step.expect_absent.is_empty() && Scenario::expected(step).is_none() && !replied {
                return Err(format!("step {n}: expect_absent needs a send or an expect"));
            }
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

/// A relative path that stays below where it starts, on every system: no
/// `\` and no `:` (a Windows drive or stream), whatever this one is.
pub fn relative(path: &str) -> bool {
    !path.contains(['\\', ':'])
        && !Path::new(path).as_os_str().is_empty()
        && (Path::new(path).components()).all(|c| matches!(c, std::path::Component::Normal(_)))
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
    fn named_sends_and_awaits_are_checked() {
        let ok = Scenario::parse(
            r#"
name = "x"
clients = ["a", "b"]
[[step]]
send = { type = "command.run", cwd = "", name = "slow", args = "" }
as = "slow"
[[step]]
send = { type = "sessions.list" }
as = "list"
[[step]]
await = "list"
before = "slow"
expect = { type = "ok" }
save = { n = "result.sessions" }
[[step]]
await = "slow"
"#,
        )
        .unwrap();
        assert_eq!(ok.steps[0].send_as.as_deref(), Some("slow"));
        assert_eq!(ok.steps[2].before.as_deref(), Some("slow"));
        // No clients is an error, not a panic, whatever the steps.
        let none = Scenario::parse("name = \"x\"\nclients = []\n[[step]]\nsleep_ms = 1\n");
        assert!(none.unwrap_err().contains("needs a client"));
        let send = "send = { type = \"sessions.list\" }";
        for (steps, why) in [
            ("as = \"x\"", "as names a send"),
            (
                &*format!("{send}\nas = \"x\"\nexpect = {{ type = \"ok\" }}"),
                "go on the await",
            ),
            (
                &*format!("{send}\nas = \"x\"\n[[step]]\n{send}\nas = \"x\""),
                "taken",
            ),
            ("await = \"x\"", "no earlier as"),
            (
                &*format!("{send}\nas = \"x\"\n[[step]]\nclient = \"b\"\nawait = \"x\""),
                "client a sent it",
            ),
            (
                &*format!(
                    "{send}\nas = \"x\"\n[[step]]\nawait = \"x\"\nexpect = {{ type = \"event\" }}"
                ),
                "expects a reply",
            ),
            (
                &*format!("{send}\nas = \"x\"\n[[step]]\nawait = \"x\"\nbefore = \"x\""),
                "names the awaited",
            ),
            (
                &*format!("{send}\nbefore = \"x\""),
                "before goes with await",
            ),
            (
                &*format!("{send}\nas = \"x\"\n[[step]]\nawait = \"x\"\nsleep_ms = 5"),
                "one of",
            ),
            (&*format!("{send}\ntogether = true"), "together goes with"),
            (
                &*format!("{send}\n[[step]]\nsleep_ms = 1\ntogether = true"),
                "together goes with",
            ),
        ] {
            let text = format!("name = \"x\"\nclients = [\"a\", \"b\"]\n[[step]]\n{steps}\n");
            let err = Scenario::parse(&text).unwrap_err();
            assert!(err.contains(why), "{steps}: {err}");
        }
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
            ("[scripts]\n\"a/src/b/c.luau\" = \"\"\n", "plain file name"),
            ("[scripts]\n\"a/src/../c.luau\" = \"\"\n", "plain file name"),
            ("[scripts]\n\"/etc/x.luau\" = \"\"\n", "plain file name"),
            ("[chats]\n\"../x\" = \"stored-chat.jsonl\"\n", "plain id"),
            ("[repos]\n\"../x\" = { branch = \"main\" }\n", "plain name"),
            ("[repos]\nx = { branch = \"../main\" }\n", "branch name"),
            (
                "[repos]\nx = { branch = \"main\", fake_claude = \"../../y.jsonl\" }\n",
                "relative path",
            ),
            ("[chats]\nc1 = \"../../secret.jsonl\"\n", "relative path"),
            (
                "fake_claude = \"/home/me/.claude/x.jsonl\"\n",
                "relative path",
            ),
            ("fake_claude = 'C:\\x.jsonl'\n", "relative path"),
            ("fake_claude = 'C:x.jsonl'\n", "relative path"),
            ("fake_claude = '..\\x.jsonl'\n", "relative path"),
            ("fake_claude = '\\\\srv\\share\\x.jsonl'\n", "relative path"),
            ("[repos]\nx = { branch = 'a\\b' }\n", "branch name"),
            (
                "[repos]\nalpha = { branch = \"main\" }\nAlpha = { branch = \"main\" }\n",
                "only in case",
            ),
            (
                "[scripts]\n\"hi.luau\" = \"\"\n\"HI.luau\" = \"\"\n",
                "only in case",
            ),
            (
                "[scripts]\n\"Widget/init.luau\" = \"\"\n\"widget/plugin.toml\" = \"\"\n",
                "only in case",
            ),
            // A file and a folder of one name (in any case).
            (
                "[scripts]\n\"Widget.luau\" = \"\"\n\"widget.luau/init.luau\" = \"\"\n",
                "file \"Widget.luau\"",
            ),
            (
                "[scripts]\n\"w.luau\" = \"\"\n\"w.luau/init.luau\" = \"\"\n",
                "only in case, or not at all",
            ),
            ("[client.a]\nkind = \"toaster\"\n", "kind"),
            (
                "[client.a]\nkind = \"tui\"\nprotocol = 6\n",
                "kind goes with",
            ),
        ];
        for (part, why) in refused {
            let text = format!("name = \"x\"\nclients = [\"a\"]\n{part}");
            let error = Scenario::parse(&text).unwrap_err();
            assert!(error.contains(why), "{part}: {error}");
        }
        let fine = "name = \"x\"\nclients = [\"a\"]\n[scripts]\n\"hi.luau\" = \"\"\n";
        Scenario::parse(fine).unwrap();
        let one_folder =
            "name = \"x\"\n[scripts]\n\"w/init.luau\" = \"\"\n\"w/plugin.toml\" = \"\"\n";
        Scenario::parse(one_folder).unwrap();
        let v2 =
            "name = \"x\"\n[scripts]\n\"w/src/init.luau\" = \"\"\n\"w/plugin.toml\" = \"\"\n";
        Scenario::parse(v2).unwrap();
        let window = "name = \"x\"\nclients = [\"a\"]\n[client.a]\nkind = \"tui\"\n";
        let window = Scenario::parse(window).unwrap();
        assert_eq!(window.client["a"].kind, Some(ClientKind::Tui));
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
        let paths = [
            root.join("protocol/conformance"),
            root.join("qa/scenarios"),
            root.join("qa/golden/scenarios"),
        ];
        let files = files(&paths).unwrap();
        assert!(files.len() >= 2, "{files:?}");
        for file in files {
            Scenario::load(&file).unwrap();
        }
    }

    #[test]
    fn the_readme_example_parses() {
        let readme = include_str!("../README.md");
        let from = readme.find("## Scenarios").unwrap();
        let block = readme[from..].split("```toml").nth(1).unwrap();
        let example = block.split("```").next().unwrap();
        Scenario::parse(example).unwrap();
    }
}
