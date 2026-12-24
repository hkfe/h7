//! Drive named clients from stdin. Each reads and prints independently,
//! including while stdin is idle or a different client is waiting.

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use h7_client::{Client, HelloOpts, ServerError};
use h7_protocol::transport;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::matcher;
use crate::spawn::{self, Bins, Sandbox};

const WITHIN: Duration = Duration::from_secs(10);

/// How long a connect waits for a starting server: as long as the real
/// client does, since a loaded Windows runner can take more than
/// [`WITHIN`] to start a fresh home.
const CONNECT: Duration = h7_client::WAIT;

#[derive(Default)]
struct Args {
    home: Option<PathBuf>,
    clients: Vec<String>,
    server: Option<PathBuf>,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut parsed = Args::default();
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        let mut value = || {
            args.next()
                .filter(|s| !s.is_empty() && !s.starts_with("--"))
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match flag.as_str() {
            "--home" => parsed.home = Some(PathBuf::from(value()?)),
            "--server" => parsed.server = Some(PathBuf::from(value()?)),
            "--client" => {
                let name = value()?;
                if name.contains(char::is_whitespace) || parsed.clients.contains(name) {
                    return Err(format!("invalid or repeated client name {name:?}"));
                }
                parsed.clients.push(name.clone());
            }
            _ => return Err(format!("unknown argument {flag}\n{}", crate::USAGE)),
        }
    }
    if parsed.clients.is_empty() {
        parsed.clients.push("a".into());
    }
    Ok(parsed)
}

#[derive(Debug, PartialEq)]
enum Line<'a> {
    Skip,
    Send(Value),
    Client(&'a str),
    Wait(Value, Duration),
    Save(&'a str, &'a str),
    Sleep(Duration),
}

fn millis(text: &str) -> Result<Duration, String> {
    text.parse()
        .map(Duration::from_millis)
        .map_err(|_| format!("expected milliseconds, got {text:?}"))
}

/// Split a wait at its last space so the subset can contain spaces too.
fn parse_line(line: &str) -> Result<Line<'_>, String> {
    let line = line.trim_start();
    if line.is_empty() || line.starts_with("# ") {
        return Ok(Line::Skip);
    }
    let line = line.trim_end();
    let object = |text: &str| match serde_json::from_str(text) {
        Ok(value @ Value::Object(_)) => Ok(value),
        Ok(_) => Err("expected a JSON object".to_string()),
        Err(e) => Err(format!("bad JSON: {e}")),
    };
    if !line.starts_with('#') {
        return object(line).map(Line::Send);
    }
    let (directive, args) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let args = args.trim_start();
    match directive {
        "#client" if !args.is_empty() && !args.contains(char::is_whitespace) => {
            Ok(Line::Client(args))
        }
        "#sleep" => Ok(Line::Sleep(millis(args)?)),
        "#save" => {
            let mut fields = args.split_whitespace();
            match (fields.next(), fields.next(), fields.next()) {
                (Some(name), Some(path), None) => Ok(Line::Save(name, path)),
                _ => Err("expected #save NAME PATH".into()),
            }
        }
        "#wait" => {
            let (want, ms) = args
                .rsplit_once(char::is_whitespace)
                .ok_or("expected #wait SUBSET-OR-TYPE MS")?;
            let want = want.trim_end();
            let subset = if want
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
            {
                json!({"type":want})
            } else {
                object(want)?
            };
            Ok(Line::Wait(subset, millis(ms)?))
        }
        _ => Err(format!("unknown or malformed directive {directive}")),
    }
}

enum Error {
    Usage(String),
    Failed(String),
}

use Error::{Failed, Usage};

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Failed(e.to_string())
    }
}

pub async fn run(args: &[String]) -> ExitCode {
    let result = match parse(args) {
        Ok(args) => start(args).await,
        Err(why) => Err(Usage(why)),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(Usage(why)) => {
            eprintln!("h7-qa repl: {why}");
            ExitCode::from(2)
        }
        Err(Failed(why)) => {
            eprintln!("h7-qa repl: {why}");
            ExitCode::FAILURE
        }
    }
}

/// Resolve aliases without creating the home, even when only its parents
/// exist. canonical_home itself would create it.
fn resolve(path: &Path) -> io::Result<PathBuf> {
    match path.canonicalize() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
                return Err(e);
            };
            Ok(resolve(parent)?.join(name))
        }
        result => result,
    }
}

fn qa_home(dir: &Path, user: &Path) -> io::Result<PathBuf> {
    let default = user.join(".h7");
    let same = |a: &Path, b: &Path| {
        a == b
            || (cfg!(windows)
                && a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase())
    };
    if dir == Path::new("~/.h7")
        || same(dir, &default)
        || same(&resolve(&std::path::absolute(dir)?)?, &resolve(&default)?)
    {
        return Err(io::Error::other(
            "refusing to use the default H7 home (~/.h7)",
        ));
    }
    transport::canonical_home(dir)
}

/// A home the REPL may drive: its `config.toml` runs fake-claude for
/// every backend a thread can start on. `claude` (and any
/// `backends.claude.program`, which sessions run first) is fake-claude;
/// an enabled Codex's `program` is fake-claude too; no other backend is
/// enabled, as none has a fake. A server reads the top-level `claude`
/// when it starts, so one started with a real program and changed since
/// is not caught. Checked before connecting and again before every
/// request ([`still_fake`]): the server reads `[backends]` at each open.
fn fakes_claude(home: &Path) -> Result<(), String> {
    let text =
        fs::read_to_string(home.join("config.toml")).map_err(|e| format!("config.toml: {e}"))?;
    let config: toml::Table = toml::from_str(&text).map_err(|e| format!("config.toml: {e}"))?;
    let is_fake = |program: Option<&toml::Value>| {
        let program = program.and_then(toml::Value::as_str).unwrap_or("");
        Path::new(program).file_stem().and_then(|s| s.to_str()) == Some("fake-claude")
    };
    if !is_fake(config.get("claude")) {
        return Err("its config.toml does not set claude to fake-claude; the REPL never drives a real claude".into());
    }
    let Some(backends) = config.get("backends") else {
        return Ok(());
    };
    let backends =
        (backends.as_table()).ok_or("its config.toml has a `backends` that is not a table")?;
    for (id, backend) in backends {
        let Some(backend) = backend.as_table() else {
            return Err(format!(
                "its config.toml has a `backends.{id}` that is not a table"
            ));
        };
        let enabled = backend.get("enabled").and_then(toml::Value::as_bool) == Some(true);
        match id.as_str() {
            // Always enabled: its program, if named, overrides `claude`.
            "claude" if backend.contains_key("program") && !is_fake(backend.get("program")) => {
                return Err("its config.toml sets backends.claude.program to a program that is not fake-claude".into());
            }
            "claude" => {}
            "codex" if enabled && !is_fake(backend.get("program")) => {
                return Err("its config.toml enables codex without program = fake-claude; the REPL never drives a real codex".into());
            }
            _ if enabled && id != "codex" => {
                return Err(format!(
                    "its config.toml enables backends.{id}, which has no fake; the REPL never drives a real one"
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

/// [`fakes_claude`] for a home the REPL is connected to: a config.toml
/// changed since (by a request, say) stops the REPL before the next one.
fn still_fake(home: &Path) -> Result<(), Error> {
    fakes_claude(home).map_err(|why| Failed(format!("{}: changed: {why}", home.display())))
}

/// With `--home`, the server already listening there (never one started
/// for it: that home's config might run the real `claude`). Without it, a
/// sandbox server, as `run` starts, kept only when something failed.
async fn start(args: Args) -> Result<(), Error> {
    if let Some(dir) = args.home {
        let user = std::env::home_dir()
            .ok_or_else(|| Usage("cannot locate the default H7 home".into()))?;
        let home = qa_home(&dir, &user).map_err(|e| Usage(format!("{}: {e}", dir.display())))?;
        fakes_claude(&home).map_err(|why| Usage(format!("{}: {why}", home.display())))?;
        let endpoint = transport::endpoint(&home);
        let first = Client::connect_within(&endpoint, CONNECT)
            .await
            .map_err(|e| Failed(format!("no server at {}: {e}", home.display())))?;
        // Kept with the home: its server keeps the threads opened here.
        let work = home.join("qa-work");
        fs::create_dir_all(&work)?;
        return drive(&args.clients, &home, &work, Some(first)).await;
    }
    let bins = Bins::find(args.server).map_err(Usage)?;
    let mut sandbox = Sandbox::start(&bins, |root| {
        spawn::setup(root, &bins.fake_claude, None, &BTreeMap::new())
    })
    .map_err(Failed)?;
    let result = async {
        sandbox.spawn().map_err(Failed)?;
        drive(&args.clients, &sandbox.home, &sandbox.work, None).await
    }
    .await;
    if result.is_err() {
        sandbox.root.keep = true;
        eprintln!("h7-qa repl: kept {}", sandbox.root.path.display());
    }
    result
}

/// One task owns each connection. A wait consumes only its own inbox,
/// leaving messages from other clients available for later waits.
struct Window {
    requests: mpsc::Sender<Value>,
    inbox: mpsc::Receiver<Value>,
    task: JoinHandle<Result<(), String>>,
    next_id: u64,
}

impl Window {
    async fn open(mut client: Client, home: &Path, name: &str, many: bool) -> Result<Self, Error> {
        let opts = HelloOpts::new("h7-qa", env!("CARGO_PKG_VERSION")).key_of(home)?;
        client.set_wait(WITHIN);
        let ok = client
            .hello(opts)
            .await
            .map_err(|e| Failed(format!("client {name} hello: {e}")))?;
        let hello = json!({
            "type": "hello_ok",
            "protocol": ok.protocol,
            "server_version": ok.server_version,
            "epoch": ok.epoch,
        });
        let prefix = if many {
            format!("{name}\t")
        } else {
            String::new()
        };
        let (requests, mut outgoing) = mpsc::channel(1);
        let (messages, inbox) = mpsc::channel(h7_client::MAX_QUEUED);
        let record = move |message| {
            messages
                .try_send(message)
                .map_err(|_| "too many unread messages".to_string())
        };
        let show = move |message: &Value| {
            let mut out = io::stdout().lock();
            writeln!(out, "{prefix}{message}")
                .and_then(|()| out.flush())
                .map_err(|e| e.to_string())
        };
        show(&hello).map_err(Failed)?;
        record(hello).map_err(Failed)?;
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    request = outgoing.recv() => {
                        let Some(request) = request else { break };
                        client.send(&request).await.map_err(|e| e.to_string())?;
                    }
                    reply = client.next_value() => match reply {
                        Ok(message) => {
                            show(&message)?;
                            record(message)?;
                        }
                        Err(ServerError::TimedOut) => continue,
                        // Before EOF: what was sent since may be lost.
                        Err(ServerError::Closed) => {
                            return Err("the server closed the connection".into());
                        }
                        Err(e) => return Err(e.to_string()),
                    }
                }
            }
            // EOF can follow a send immediately. Give replies already on
            // their way the same short drain as the scenario runner.
            let drain = async {
                loop {
                    match client.next_value().await {
                        Ok(message) => show(&message)?,
                        Err(ServerError::Closed) => return Ok(()),
                        Err(ServerError::TimedOut) => continue,
                        Err(e) => return Err(e.to_string()),
                    }
                }
            };
            timeout(Duration::from_millis(200), drain)
                .await
                .unwrap_or(Ok(()))
        });
        Ok(Self {
            requests,
            inbox,
            task,
            next_id: 1001,
        })
    }

    async fn send(&mut self, mut request: Value) -> Result<(), Error> {
        if request.get("id").is_none() {
            request["id"] = json!(self.next_id);
        }
        if let Some(id) = request["id"].as_u64() {
            let next = id
                .checked_add(1)
                .ok_or_else(|| Usage("request id too large".into()))?;
            self.next_id = self.next_id.max(next);
        }
        self.requests
            .send(request)
            .await
            .map_err(|_| Failed("connection closed".into()))
    }

    /// The deadline covers the whole search, including unrelated messages.
    async fn wait(&mut self, name: &str, want: &Value, within: Duration) -> Result<Value, Error> {
        let mut seen = VecDeque::new();
        let search = async {
            while let Some(message) = self.inbox.recv().await {
                if matcher::matches(want, &message) {
                    return Some(message);
                }
                if seen.len() == 5 {
                    seen.pop_front();
                }
                seen.push_back(message);
            }
            None
        };
        let why = match timeout(within, search).await {
            Ok(Some(message)) => return Ok(message),
            Ok(None) => "connection closed".into(),
            Err(_) => format!("timed out after {} ms", within.as_millis()),
        };
        Err(Failed(format!(
            "client {name} #wait {want}: {why}\nlast seen {}",
            json!(seen)
        )))
    }
}

/// Read stdin on the main thread. The runtime's workers keep draining the
/// pipes, and a failed wait can exit without another line of input.
async fn drive(
    names: &[String],
    home: &Path,
    work: &Path,
    mut first: Option<Client>,
) -> Result<(), Error> {
    fs::write(
        work.join("fake-claude.jsonl"),
        include_bytes!("../../../server/h7-claude/tests/fixtures/text.jsonl"),
    )?;
    let endpoint = transport::endpoint(home);
    let mut windows = BTreeMap::new();
    for name in names {
        let client = match first.take() {
            Some(client) => client,
            None => Client::connect_within(&endpoint, CONNECT).await?,
        };
        let window = Window::open(client, home, name, names.len() > 1).await?;
        windows.insert(name.as_str(), window);
    }
    let mut result = lines(&mut windows, &names[0], work, home).await;
    // Close all request channels together so every connection drains in
    // the same 200 ms. Keep their inboxes alive for the last messages.
    let closing: Vec<_> = windows
        .into_iter()
        .map(|(name, window)| (name, window.inbox, window.task))
        .collect();
    for (name, _inbox, task) in closing {
        let done = task.await.unwrap_or_else(|e| Err(e.to_string()));
        if let Err(why) = done
            && result.is_ok()
        {
            result = Err(Failed(format!("client {name}: {why}")));
        }
    }
    result
}

async fn lines<'a>(
    windows: &mut BTreeMap<&'a str, Window>,
    mut current: &'a str,
    work: &Path,
    home: &Path,
) -> Result<(), Error> {
    let mut saved = BTreeMap::from([
        ("WORK".to_string(), json!(work.to_string_lossy())),
        ("HOME7".to_string(), json!(home.to_string_lossy())),
    ]);
    let mut last = None;
    for line in io::stdin().lines() {
        let line = line?;
        let window = windows
            .get_mut(current)
            .ok_or_else(|| Usage(format!("no client {current}")))?;
        match parse_line(&line).map_err(Usage)? {
            Line::Skip => {}
            Line::Client(name) => {
                let (&name, _) = windows
                    .get_key_value(name)
                    .ok_or_else(|| Usage(format!("no client {name}")))?;
                current = name;
            }
            Line::Sleep(within) => tokio::time::sleep(within).await,
            Line::Send(request) => {
                let request = matcher::substitute_line(&request, &saved).map_err(Usage)?;
                spawn::inside_work(work, &request).map_err(Usage)?;
                still_fake(home)?;
                window.send(request).await?;
            }
            Line::Wait(want, within) => {
                let want = matcher::substitute_line(&want, &saved).map_err(Usage)?;
                last = Some(window.wait(current, &want, within).await?);
            }
            Line::Save(name, path) => {
                let message = last
                    .as_ref()
                    .ok_or_else(|| Usage("#save needs a successful #wait".into()))?;
                let value = matcher::get(message, path)
                    .ok_or_else(|| Usage(format!("nothing at {path} to save as {name}")))?;
                saved.insert(name.into(), value.clone());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::spawn::TempRoot;

    // A slow start on a loaded Windows runner failed scenarios that a
    // user's client, waiting longer, would have survived.
    #[test]
    fn a_connect_waits_for_the_server_as_long_as_the_real_client() {
        assert_eq!(CONNECT, h7_client::WAIT);
        assert_eq!(crate::runner::CONNECT, h7_client::WAIT);
        assert!(CONNECT > WITHIN);
    }

    #[test]
    fn client_names_are_unique_and_in_command_line_order() {
        let args = |line: &str| {
            parse(
                &line
                    .split_whitespace()
                    .map(str::to_string)
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(parse(&[]).unwrap().clients, ["a"]);
        let parsed = args("--client z --home dir --client a --server bin").unwrap();
        assert_eq!(parsed.clients, ["z", "a"]);
        assert_eq!(parsed.home, Some("dir".into()));
        assert_eq!(parsed.server, Some("bin".into()));
        assert!(args("--client a --client a").is_err());
        assert!(args("--home --client a").is_err());
        assert!(args("--unknown").is_err());
    }

    #[test]
    fn wait_takes_a_type_or_a_subset_with_spaces() {
        let limit = Duration::from_millis(300);
        assert_eq!(
            parse_line(" #wait  ok  300 ").unwrap(),
            Line::Wait(json!({"type":"ok"}), limit)
        );
        let subset = json!({"type":"event","event":{"text":"two words"}});
        assert_eq!(
            parse_line(r#"#wait {"type": "event", "event": {"text":"two words"}} 300"#).unwrap(),
            Line::Wait(subset, limit)
        );
    }

    #[test]
    fn requests_comments_and_directives() {
        assert_eq!(parse_line("   ").unwrap(), Line::Skip);
        assert_eq!(parse_line("# a comment").unwrap(), Line::Skip);
        assert_eq!(parse_line("#client b").unwrap(), Line::Client("b"));
        assert_eq!(
            parse_line("#save sid result.0.id").unwrap(),
            Line::Save("sid", "result.0.id")
        );
        assert_eq!(
            parse_line("#sleep 4").unwrap(),
            Line::Sleep(Duration::from_millis(4))
        );
        assert_eq!(
            parse_line(r#"{"type":"sessions.list","id":9}"#).unwrap(),
            Line::Send(json!({"type":"sessions.list","id":9}))
        );
    }

    #[test]
    fn bad_json_and_bad_directives_are_input_errors() {
        for line in [
            "{",
            "[]",
            "null",
            "#unknown",
            "#client",
            "#client a b",
            "#save name",
            "#save name path extra",
            "#sleep -1",
            "#sleep 1 2",
            "#wait ok",
            "#wait {broken} 500",
            "#wait ok extra 10",
            "#wait ok soon",
        ] {
            assert!(parse_line(line).is_err(), "{line}");
        }
    }

    #[test]
    fn only_a_home_with_fake_claude_is_driven() {
        let root = TempRoot::new().unwrap();
        let home = &root.path;
        assert!(fakes_claude(home).is_err());
        fs::write(home.join("config.toml"), "model = \"haiku\"\n").unwrap();
        assert!(fakes_claude(home).is_err());
        fs::write(home.join("config.toml"), "claude = \"/usr/bin/claude\"\n").unwrap();
        assert!(fakes_claude(home).is_err());
        fs::write(
            home.join("config.toml"),
            "claude = \"/x/fake-claude.exe\"\n",
        )
        .unwrap();
        assert!(fakes_claude(home).is_ok());
        // Sessions run [backends.claude].program first.
        let both = |program: &str| {
            let text = format!(
                "claude = \"/x/fake-claude.exe\"\n[backends.claude]\nprogram = \"{program}\"\n"
            );
            fs::write(home.join("config.toml"), text).unwrap();
            fakes_claude(home)
        };
        assert!(both("claude").is_err());
        assert!(both("/usr/bin/claude").is_err());
        assert!(both("").is_err());
        assert!(both("/y/fake-claude").is_ok());
    }

    #[test]
    fn a_config_changed_after_connecting_stops_the_next_request() {
        let root = TempRoot::new().unwrap();
        let home = &root.path;
        let config = |program: &str| {
            let text = format!(
                "claude = \"/x/fake-claude\"\n[backends.claude]\nprogram = \"{program}\"\n"
            );
            fs::write(home.join("config.toml"), text).unwrap();
        };
        config("/y/fake-claude");
        // Checked before connecting.
        assert!(fakes_claude(home).is_ok());
        assert!(still_fake(home).is_ok());
        // Then a request (or anyone) saves a real claude.
        config("/usr/bin/claude");
        assert!(matches!(still_fake(home), Err(Error::Failed(_))));
        fs::remove_file(home.join("config.toml")).unwrap();
        assert!(still_fake(home).is_err());
    }

    #[test]
    fn only_a_home_whose_enabled_backends_are_fake_is_driven() {
        let root = TempRoot::new().unwrap();
        let home = &root.path;
        let fake = "claude = \"/x/fake-claude\"\n";
        for (rest, ok) in [
            ("[backends.codex]\nenabled = false\n", true),
            (
                "[backends.codex]\nenabled = true\nprogram = \"/x/fake-claude\"\n",
                true,
            ),
            ("[backends.codex]\nenabled = true\n", false),
            (
                "[backends.codex]\nenabled = true\nprogram = \"/usr/bin/codex\"\n",
                false,
            ),
            ("[backends.claude]\nprogram = \"/usr/bin/claude\"\n", false),
            ("[backends.claude]\nprogram = \"/x/fake-claude\"\n", true),
            ("[backends.gemini]\nenabled = true\n", false),
            (
                "[backends.custom]\nkind = \"acp\"\ncommand = [\"a\"]\nenabled = true\n",
                false,
            ),
            ("[backends.gemini]\nenabled = false\n", true),
            ("backends = 1\n", false),
        ] {
            fs::write(home.join("config.toml"), format!("{fake}{rest}")).unwrap();
            assert_eq!(fakes_claude(home).is_ok(), ok, "{rest}");
        }
    }

    #[test]
    fn the_default_home_is_refused_before_it_is_created() {
        let root = TempRoot::new().unwrap();
        let user = &root.path;
        let default = user.join(".h7");
        assert!(qa_home(&default, user).is_err());
        assert!(!default.exists());
        fs::create_dir(&default).unwrap();
        let alias = default.join("..").join(".h7");
        assert!(qa_home(&alias, user).is_err());
        assert!(qa_home(&user.join("other"), user).is_ok());
    }
}
