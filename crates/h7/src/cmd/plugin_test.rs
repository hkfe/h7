//! `h7 plugin test <dir>`: a throwaway home, an in-process server with the fake backend and the
//! plugin under test, and the plugin's tests run by `h7_plugin::testkit` against it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use h7_client::{Client, ClientError, ConnectOptions};
use h7_plugin::config::PluginsFile;
use h7_plugin::manager::{ManagerOptions, PluginManager};
use h7_plugin::permissions::{Manifest, read_manifest};
use h7_plugin::testkit::{Driver, run_dir};
use h7_protocol::event::AgentEvent;
use h7_protocol::methods::{
    ClientKind, Empty, SessionApproveParams, SessionCreateParams, SessionCreateResult,
    SessionEventParams, SessionSendParams, SessionSendResult, SessionSubscribeParams,
    SessionSubscribeResult, capability, method,
};
use h7_protocol::plugin::{
    CommandCompleteParams, CommandCompleteResult, CommandRunParams, PluginListResult, PluginState,
    is_plugin_name,
};
use h7_protocol::version::Version;

use crate::render::printable;

const HARNESS_ERROR: u8 = 2;

pub fn run(dir: &Path, filter: Option<String>, yes: bool) -> anyhow::Result<ExitCode> {
    let harness_error = |message: String| {
        eprintln!("h7: {}", printable(&message));
        Ok(ExitCode::from(HARNESS_ERROR))
    };
    let dir = match std::fs::canonicalize(dir) {
        Ok(dir) => dir,
        Err(error) => return harness_error(format!("{}: {error}", dir.display())),
    };
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !is_plugin_name(&name) || !dir.join("init.luau").is_file() {
        return harness_error(format!(
            "{} is not a plugin folder (a valid name holding init.luau)",
            dir.display()
        ));
    }
    // Read before H7_HOME moves: the user's installed plugins are one place libraries come from.
    let libraries = match find_libraries(&dir, &h7_protocol::paths::plugins_dir()) {
        Ok(libraries) => libraries,
        Err(error) => return harness_error(error),
    };
    let home = tempfile::tempdir()?;
    // SAFETY: no other thread exists yet (no runtime has been built); the server reads H7_HOME
    // through `paths` for the rest of this process.
    unsafe { std::env::set_var("H7_HOME", home.path()) };
    let plugins = h7_protocol::paths::plugins_dir();
    let target = plugins.join(&name);
    copy_dir(&dir, &target)?;
    for library in &libraries {
        copy_dir(&library.dir, &plugins.join(&library.name))?;
    }
    let manifest = match read_manifest(&target) {
        Err(error) => return harness_error(error),
        Ok(manifest) => manifest,
    };
    // What the plugin's tests may `require("@lib")`: its own declared libraries, as the server
    // loads them.
    let declared: Vec<(String, PathBuf)> = manifest
        .as_ref()
        .map(|m| {
            m.permissions
                .dependencies
                .keys()
                .map(|lib| (lib.clone(), plugins.join(lib)))
                .collect()
        })
        .unwrap_or_default();
    let mut asking: Vec<(&str, &str, &Manifest)> = Vec::new();
    if let Some(manifest) = &manifest {
        asking.push(("plugin", name.as_str(), manifest));
    }
    asking.extend(
        libraries
            .iter()
            .map(|l| ("library", l.name.as_str(), &l.manifest)),
    );
    asking.retain(|(_, _, m)| !m.permissions.is_empty());
    if !asking.is_empty() {
        for (kind, who, manifest) in &asking {
            println!(
                "{kind} {} asks to (its tests run with these permissions on this machine):",
                printable(who)
            );
            for line in manifest.permissions.describe() {
                println!("  - {}", printable(&line));
            }
        }
        if !yes {
            eprint!("grant them for this test run? [y/N] ");
            let mut reply = String::new();
            std::io::stdin().read_line(&mut reply)?;
            if !matches!(reply.trim().to_lowercase().as_str(), "y" | "yes") {
                return harness_error("not granted".into());
            }
        }
        let version_of = |lib: &str| {
            let version = libraries
                .iter()
                .find(|l| l.name == lib)
                .and_then(|l| l.manifest.version)
                .unwrap_or(Version::ZERO);
            version.to_string()
        };
        let mut file = PluginsFile::default();
        for (_, who, manifest) in &asking {
            file.approved
                .insert((*who).to_owned(), manifest.permissions.clone());
            let deps = &manifest.permissions.dependencies;
            if !deps.is_empty() {
                let versions = deps.keys().map(|lib| (lib.clone(), version_of(lib)));
                file.approved_libraries
                    .insert((*who).to_owned(), versions.collect());
            }
        }
        file.save(&h7_protocol::paths::plugins_file())?;
    }
    super::runtime()?.block_on(async move {
        let manager = PluginManager::new(ManagerOptions::from_home());
        let host = Arc::clone(&manager);
        let server = tokio::spawn(async move {
            h7_server::run(h7_server::ServerConfig {
                enable_fake_backend: true,
                take_start_lock: true,
                plugins: Some(host),
                ..Default::default()
            })
            .await
        });
        let mut client = match connect().await {
            Ok(client) => client,
            Err(error) => return harness_error(format!("cannot reach the test server: {error}")),
        };
        let notifications = client.take_notifications();
        let list: PluginListResult = client.request(method::PLUGIN_LIST, Empty {}).await?;
        match list.plugins.iter().find(|p| p.name == name) {
            Some(info) if info.state == PluginState::Loaded => {}
            Some(info) => {
                return harness_error(format!(
                    "{name} did not load: {}",
                    info.detail.as_deref().unwrap_or("no detail")
                ));
            }
            None => return harness_error(format!("{name} was not found by the server")),
        }
        let client = Arc::new(client);
        let driver: Arc<dyn Driver> = Arc::new(ClientDriver::new(
            Arc::clone(&client),
            notifications,
            name.clone(),
        ));
        let outcomes = run_dir(
            &dir,
            filter,
            declared,
            driver,
            tokio::runtime::Handle::current(),
        )
        .await;
        let _ = client
            .request::<_, Empty>(method::SERVER_SHUTDOWN, Empty {})
            .await;
        let _ = tokio::time::timeout(Duration::from_secs(10), server).await;
        let outcomes = match outcomes {
            Ok(outcomes) => outcomes,
            Err(error) => return harness_error(error),
        };
        let failed = outcomes.iter().filter(|o| !o.passed).count();
        for o in &outcomes {
            if o.passed {
                println!("ok   {}  ({})", printable(&o.name), o.file);
            } else {
                println!("FAIL {}  ({})", printable(&o.name), o.file);
                println!("     {}", printable(o.message.as_deref().unwrap_or("")));
            }
        }
        println!("{} passed, {} failed", outcomes.len() - failed, failed);
        Ok(if failed == 0 {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        })
    })
}

/// A library the plugin under test needs, directly or through another library.
struct Library {
    name: String,
    dir: PathBuf,
    manifest: Manifest,
}

/// Every library `dir`'s plugin depends on, directly or not. Each is looked for next to the
/// plugin's folder first (a repository of several plugins), then among the installed plugins.
fn find_libraries(dir: &Path, installed: &Path) -> Result<Vec<Library>, String> {
    let siblings = dir.parent();
    let mut found: Vec<Library> = Vec::new();
    let mut wanted: Vec<String> = match read_manifest(dir)? {
        Some(manifest) => manifest.permissions.dependencies.into_keys().collect(),
        None => Vec::new(),
    };
    while let Some(lib) = wanted.pop() {
        if found.iter().any(|l| l.name == lib) || dir.file_name().is_some_and(|n| *n == *lib) {
            continue;
        }
        let candidates = siblings.map(|s| s.join(&lib)).into_iter();
        let Some(lib_dir) = candidates
            .chain(std::iter::once(installed.join(&lib)))
            // Not through a symlink: `copy_dir` copies real files only.
            .find(|d| std::fs::symlink_metadata(d.join("init.luau")).is_ok_and(|m| m.is_file()))
        else {
            return Err(format!(
                "library {lib} not found: put its folder next to the plugin's, or install it"
            ));
        };
        let manifest = read_manifest(&lib_dir)?.unwrap_or(Manifest {
            description: None,
            permissions: Default::default(),
            api: 1,
            version: None,
        });
        wanted.extend(manifest.permissions.dependencies.keys().cloned());
        found.push(Library {
            name: lib,
            dir: lib_dir,
            manifest,
        });
    }
    Ok(found)
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            if entry.file_name() != ".git" {
                copy_dir(&entry.path(), &target)?;
            }
        } else if kind.is_file() {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

async fn connect() -> Result<Client, ClientError> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let options = ConnectOptions {
            autostart: false,
            kind: ClientKind::Cli,
            capabilities: [capability::COMMANDS, capability::COMPLETION]
                .iter()
                .map(|c| (*c).to_owned())
                .collect(),
        };
        match Client::connect(options).await {
            Ok(client) => return Ok(client),
            Err(error) if tokio::time::Instant::now() > deadline => return Err(error),
            Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    }
}

type Events = Arc<Mutex<HashMap<String, Vec<AgentEvent>>>>;

struct ClientDriver {
    client: Arc<Client>,
    /// The plugin under test.
    plugin: String,
    events: Events,
    dirs: Mutex<Vec<tempfile::TempDir>>,
}

impl ClientDriver {
    /// Takes the client's notifications and keeps every session event, per session.
    fn new(
        client: Arc<Client>,
        notifications: Option<tokio::sync::mpsc::Receiver<h7_protocol::rpc::Notification>>,
        plugin: String,
    ) -> ClientDriver {
        let events = Events::default();
        if let Some(mut notifications) = notifications {
            let sink = Arc::clone(&events);
            tokio::spawn(async move {
                while let Some(n) = notifications.recv().await {
                    if n.method == method::SESSION_EVENT
                        && let Ok(p) = serde_json::from_value::<SessionEventParams>(n.params)
                    {
                        sink.lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .entry(p.session_id)
                            .or_default()
                            .push(p.event);
                    }
                }
            });
        }
        ClientDriver {
            client,
            plugin,
            events,
            dirs: Mutex::default(),
        }
    }

    fn count_ended(&self, session: &str) -> usize {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session)
            .map_or(0, |list| {
                list.iter()
                    .filter(|e| matches!(e, AgentEvent::TurnCompleted { .. }))
                    .count()
            })
    }
}

fn text(error: ClientError) -> String {
    error.to_string()
}

#[async_trait::async_trait]
impl Driver for ClientDriver {
    async fn create_session(&self) -> Result<String, String> {
        let cwd = tempfile::tempdir().map_err(|e| e.to_string())?;
        let created: SessionCreateResult = self
            .client
            .request(
                method::SESSION_CREATE,
                SessionCreateParams {
                    backend: "fake".into(),
                    cwd: cwd.path().to_path_buf(),
                    prompt: Some("hello".into()),
                    permission_mode: None,
                    model: None,
                },
            )
            .await
            .map_err(text)?;
        self.dirs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(cwd);
        let _: SessionSubscribeResult = self
            .client
            .request(
                method::SESSION_SUBSCRIBE,
                SessionSubscribeParams {
                    session_id: created.session_id.clone(),
                    from_seq: 0,
                },
            )
            .await
            .map_err(text)?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while self.count_ended(&created.session_id) == 0 {
            if tokio::time::Instant::now() > deadline {
                return Err("the session's first turn did not end".into());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok(created.session_id)
    }

    async fn send(&self, session: &str, text_: &str) -> Result<(), String> {
        let _: SessionSendResult = self
            .client
            .request(
                method::SESSION_SEND,
                SessionSendParams {
                    session_id: session.into(),
                    text: text_.into(),
                    mentions: Vec::new(),
                },
            )
            .await
            .map_err(text)?;
        Ok(())
    }

    async fn events(&self, session: &str) -> Result<Vec<serde_json::Value>, String> {
        let list = self
            .events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session)
            .cloned()
            .unwrap_or_default();
        list.iter()
            .map(|e| serde_json::to_value(e).map_err(|e| e.to_string()))
            .collect()
    }

    async fn approve(&self, session: &str, id: &str, allowed: bool) -> Result<(), String> {
        let _: Empty = self
            .client
            .request(
                method::SESSION_APPROVE,
                SessionApproveParams {
                    session_id: session.into(),
                    approval_id: id.into(),
                    approved: allowed,
                },
            )
            .await
            .map_err(text)?;
        Ok(())
    }

    async fn command(&self, session: &str, name: &str, args: &str) -> Result<(), String> {
        let _: Empty = self
            .client
            .request(
                method::COMMAND_RUN,
                CommandRunParams {
                    session_id: session.into(),
                    name: name.into(),
                    args: args.into(),
                },
            )
            .await
            .map_err(text)?;
        Ok(())
    }

    async fn complete(&self, session: &str, name: &str, args: &str) -> Result<Vec<String>, String> {
        let result: CommandCompleteResult = self
            .client
            .request(
                method::COMMAND_COMPLETE,
                CommandCompleteParams {
                    session_id: session.into(),
                    name: name.into(),
                    args: args.into(),
                },
            )
            .await
            .map_err(text)?;
        Ok(result.candidates)
    }

    async fn plugin_running(&self) -> Result<(), String> {
        let list: PluginListResult = self
            .client
            .request(method::PLUGIN_LIST, Empty {})
            .await
            .map_err(text)?;
        match list.plugins.iter().find(|p| p.name == self.plugin) {
            Some(info) if info.state == PluginState::Loaded => Ok(()),
            Some(info) => Err(format!(
                "plugin {} is {}: {}",
                self.plugin,
                format!("{:?}", info.state).to_lowercase(),
                info.detail.as_deref().unwrap_or("no detail")
            )),
            None => Err(format!("plugin {} is gone", self.plugin)),
        }
    }
}
