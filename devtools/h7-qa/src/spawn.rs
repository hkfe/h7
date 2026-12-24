//! A server for one scenario, isolated by construction: a temp home, a
//! temp Claude folder, temp locks, fake-claude, and no Discord. Nothing
//! here can reach the user's `~/.h7` or `~/.claude`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use h7_protocol::transport;
use serde_json::Value;

/// The programs a run uses.
#[derive(Debug, Clone)]
pub struct Bins {
    pub server: PathBuf,
    pub fake_claude: PathBuf,
}

impl Bins {
    /// `server`, else the `h7-server` next to this program; fake-claude from
    /// `H7_FAKE_CLAUDE`, else next to the server.
    pub fn find(server: Option<PathBuf>) -> Result<Bins, String> {
        let exe = std::env::consts::EXE_SUFFIX;
        let server = match server {
            Some(server) => server,
            None => {
                let me = std::env::current_exe().map_err(|e| e.to_string())?;
                let dir = me.parent().ok_or("this program has no folder")?;
                dir.join(format!("h7-server{exe}"))
            }
        };
        if !server.is_file() {
            return Err(format!(
                "{}: no h7-server (build it, or pass --server)",
                server.display()
            ));
        }
        let fake_claude = match std::env::var_os("H7_FAKE_CLAUDE") {
            Some(path) => PathBuf::from(path),
            None => (server.parent())
                .map(|dir| dir.join(format!("fake-claude{exe}")))
                .unwrap_or_default(),
        };
        if !fake_claude.is_file() {
            return Err(format!(
                "{}: no fake-claude (build it, or set H7_FAKE_CLAUDE)",
                fake_claude.display()
            ));
        }
        // Whatever is named, only a program called fake-claude runs as
        // claude.
        if fake_claude.file_stem().and_then(|s| s.to_str()) != Some("fake-claude") {
            return Err(format!(
                "{}: H7_FAKE_CLAUDE must name a fake-claude program",
                fake_claude.display()
            ));
        }
        // Absolute: the server runs in another folder.
        let absolute =
            |p: PathBuf| std::path::absolute(&p).map_err(|e| format!("{}: {e}", p.display()));
        Ok(Bins {
            server: absolute(server)?,
            fake_claude: absolute(fake_claude)?,
        })
    }
}

/// Variables a scenario may not set: they are what keeps it apart. The
/// same list as the TUI's golden stage (`STAGE_ENV` in
/// `clients/tui/snap/stage.tsx`); [`setup`] and the stage set them all,
/// so a golden scenario plays the same on both.
const OWN_ENV: &[&str] = &[
    "HOME",
    "USERPROFILE",
    "H7_HOME",
    "CLAUDE_CONFIG_DIR",
    "CODEX_HOME",
    "H7_LOCK_DIR",
    "H7_DISCORD_IPC",
    "H7_NOTIFY_SINK",
    "H7_NOTIFY",
    "H7_TRACE_DIR",
    "H7_TEST_V1_PLUGINS",
    "H7_PLUGIN_INDEX",
    "TZ",
    "LANG",
];

/// Variables only a testkit build of the server reads (`h7_core::testkit`):
/// any other build would run on, on the real clock, with no word. Only a
/// scenario sets them: the server never gets them from the environment
/// h7-qa runs in.
const TESTKIT_ENV: &[&str] = &["H7_TEST_CLOCK", "H7_TEST_SEED", "H7_CHAOS"];

/// Variables that tune any server's timing or start (`hub.rs`,
/// `conn.rs`, `plugins.rs`, `budget.rs`, h7-claude's `process.rs`). A
/// scenario may set them; the server never gets them from the
/// environment h7-qa runs in. The same list as the TUI's golden stage
/// (`TUNING_ENV` in `clients/tui/snap/stage.tsx`).
const TUNING_ENV: &[&str] = &[
    "H7_IDLE_TIMEOUT_MS",
    "H7_PLUGIN_BUDGET_MS",
    "H7_PLUGIN_CALL_WAIT_MS",
    "H7_OUTBOX_STALL_MS",
    "H7_FOLDER_IDLE_SECS",
    "H7_CLAUDE_INITIALIZE",
];

/// What the server never gets from the environment h7-qa runs in: only
/// what the setup and the scenario say.
fn not_inherited() -> impl Iterator<Item = &'static str> {
    (OWN_ENV.iter().chain(TESTKIT_ENV).chain(TUNING_ENV)).copied()
}

/// Whether `env` sets a variable only a testkit server reads (by its
/// name as the server reads it: [`setup`] refuses another spelling).
pub fn needs_testkit(env: &BTreeMap<String, String>) -> Option<&str> {
    (env.keys()).find_map(|key| TESTKIT_ENV.contains(&key.as_str()).then_some(key.as_str()))
}

/// Whether `server` is a testkit build: its `--version` says `+testkit`.
pub fn is_testkit(server: &Path) -> Result<bool, String> {
    let mut command = Command::new(server);
    command.arg("--version").stdin(Stdio::null());
    no_window(&mut command);
    let out = command
        .output()
        .map_err(|e| format!("{}: {e}", server.display()))?;
    Ok(String::from_utf8_lossy(&out.stdout).contains("+testkit"))
}

/// The server's `config.toml` and environment for a sandbox at `root`.
#[derive(Debug, Clone, PartialEq)]
pub struct Setup {
    pub home: PathBuf,
    pub claude_dir: PathBuf,
    pub config: String,
    pub env: Vec<(String, String)>,
}

/// The backends a scenario may enable: each runs fake-claude (Codex in
/// its `app-server` mode). Gemini, OpenCode and custom agents have no
/// fake, so enabling one would run a real CLI.
const FAKED_BACKENDS: &[&str] = &["claude", "codex"];

/// Refuses a `[backends]` table that names a program, or enables a
/// backend that has no fake, and points Codex at fake-claude whether a
/// scenario enables it in its config or later.
fn fake_backends(table: &mut toml::Table, fake_claude: &Path) -> Result<(), String> {
    let backends =
        (table.entry("backends")).or_insert_with(|| toml::Value::Table(toml::Table::new()));
    let backends =
        (backends.as_table_mut()).ok_or("config `backends` must be a table of [backends.<id>]")?;
    for (id, value) in backends.iter() {
        let backend =
            (value.as_table()).ok_or_else(|| format!("config `backends.{id}` must be a table"))?;
        for key in ["program", "command"] {
            if backend.contains_key(key) {
                return Err(format!(
                    "config may not set `backends.{id}.{key}`: QA runs only fake-claude"
                ));
            }
        }
        let enabled = backend.get("enabled").and_then(toml::Value::as_bool) == Some(true);
        if enabled && !FAKED_BACKENDS.contains(&id.as_str()) {
            return Err(format!(
                "config may not enable `backends.{id}`: it has no fake, only claude and codex do"
            ));
        }
    }
    let codex = (backends.entry("codex")).or_insert_with(|| toml::Value::Table(toml::Table::new()));
    let codex = (codex.as_table_mut()).ok_or("config `backends.codex` must be a table")?;
    codex.insert(
        "program".into(),
        toml::Value::String(fake_claude.to_string_lossy().into_owned()),
    );
    Ok(())
}

/// What a server in `root` runs with. Refuses a `config` that sets
/// `claude` or `discord`, a program of `[backends]` or a backend with no
/// fake, an `env` that sets one of [`OWN_ENV`], and a testkit or tuning
/// variable spelled in another case (Windows would apply it, Linux and
/// macOS would not).
pub fn setup(
    root: &Path,
    fake_claude: &Path,
    config: Option<&toml::Table>,
    env: &BTreeMap<String, String>,
) -> Result<Setup, String> {
    let home = root.join("h7");
    let claude_dir = root.join("claude");
    let mut table = config.cloned().unwrap_or_default();
    for key in ["claude", "discord"] {
        if table.contains_key(key) {
            return Err(format!("config may not set `{key}`"));
        }
    }
    table.insert(
        "claude".into(),
        toml::Value::String(fake_claude.to_string_lossy().into_owned()),
    );
    fake_backends(&mut table, fake_claude)?;
    let config = toml::to_string(&table).map_err(|e| e.to_string())?;
    for key in env.keys() {
        if OWN_ENV.iter().any(|own| own.eq_ignore_ascii_case(key)) {
            return Err(format!("env may not set {key}"));
        }
        if let Some(own) = (TESTKIT_ENV.iter().chain(TUNING_ENV))
            .find(|own| own.eq_ignore_ascii_case(key) && *own != key)
        {
            return Err(format!("env sets {key}: the server reads {own}"));
        }
    }
    let path = |p: PathBuf| p.to_string_lossy().into_owned();
    let mut all: Vec<(String, String)> = env.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    all.extend([
        // Nothing of the machine's own: its home, zone and language.
        ("HOME".to_string(), path(user_dir(root))),
        ("USERPROFILE".to_string(), path(user_dir(root))),
        ("TZ".to_string(), "UTC".to_string()),
        ("LANG".to_string(), "C.UTF-8".to_string()),
        ("H7_HOME".to_string(), path(home.clone())),
        ("CLAUDE_CONFIG_DIR".to_string(), path(claude_dir.clone())),
        // Never the user's ~/.codex, even were a real codex reached.
        ("CODEX_HOME".to_string(), path(root.join("codex"))),
        ("H7_LOCK_DIR".to_string(), path(root.join("locks"))),
        // Never a real Discord: a pipe nobody listens on.
        (
            "H7_DISCORD_IPC".to_string(),
            path(claude_dir.join("no-discord-ipc")),
        ),
        // Never a real notification: notes go to a file.
        ("H7_NOTIFY_SINK".to_string(), path(root.join("notes.jsonl"))),
        // No trace of the machine's own: empty is off.
        ("H7_TRACE_DIR".to_string(), String::new()),
        // The scenarios' scripts are plugin API v1 code, which 0.5.0 does
        // not load (spec 20.1): a test build loads them when told.
        ("H7_TEST_V1_PLUGINS".to_string(), "load".to_string()),
        // Never the real plugin registry: a folder that is not there.
        ("H7_PLUGIN_INDEX".to_string(), path(root.join("no-index"))),
    ]);
    Ok(Setup {
        home,
        claude_dir,
        config,
        env: all,
    })
}

/// The sandbox's home folder (`HOME`, `USERPROFILE`).
fn user_dir(root: &Path) -> PathBuf {
    root.join("user")
}

/// `$WORK`, inside the sandbox's home: Claude Code's project folders
/// (h7-history's `project_dirs`) stop at the home folder, so they never
/// walk up past the sandbox into the real profile (on Windows `%TEMP%`
/// is inside it).
fn work_dir(root: &Path) -> PathBuf {
    user_dir(root).join("work")
}

/// A temp folder, removed when dropped unless kept.
pub struct TempRoot {
    pub path: PathBuf,
    pub keep: bool,
}

impl TempRoot {
    pub fn new() -> std::io::Result<TempRoot> {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let nanos = (std::time::SystemTime::now())
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or_default();
        let path =
            std::env::temp_dir().join(format!("h7-qa-{}-{n}-{nanos:08x}", std::process::id()));
        // Made here and now, never one that was there: it is removed
        // whole at the end.
        fs::create_dir(&path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
        }
        Ok(TempRoot { path, keep: false })
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

/// Trusts folder `dir` in `home`'s `trusted.json`, keyed as h7-core's
/// `folder_key` keys it: resolved, without Windows' `\\?\` prefix,
/// lowercased on Windows.
pub fn trust(home: &Path, dir: &Path) -> Result<(), String> {
    let resolved = fs::canonicalize(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let text = resolved.to_string_lossy().into_owned();
    let text = match text.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => text.strip_prefix(r"\\?\").unwrap_or(&text).to_string(),
    };
    let key = if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    };
    let trusted = serde_json::json!({"version": 1, "folders": [key]});
    fs::write(home.join("trusted.json"), trusted.to_string()).map_err(|e| e.to_string())
}

/// A running server on a sandbox home.
pub struct Sandbox {
    pub setup: Setup,
    /// The canonical home: what the pipe name is made from.
    pub home: PathBuf,
    pub endpoint: PathBuf,
    /// `$WORK`: the chat folder fake-claude replays in.
    pub work: PathBuf,
    server: PathBuf,
    child: Option<Child>,
    // Last: the folder goes after the server is stopped.
    pub root: TempRoot,
}

impl Sandbox {
    /// Makes the sandbox; [`Sandbox::spawn`] starts the server, once the
    /// caller has put its chats and scripts in.
    pub fn start(
        bins: &Bins,
        setup_of: impl FnOnce(&Path) -> Result<Setup, String>,
    ) -> Result<Sandbox, String> {
        let root = TempRoot::new().map_err(|e| format!("a temp folder: {e}"))?;
        let setup = setup_of(&root.path)?;
        let io = |e: std::io::Error| e.to_string();
        fs::create_dir_all(&setup.claude_dir).map_err(io)?;
        fs::create_dir_all(user_dir(&root.path)).map_err(io)?;
        // Codex wants its CODEX_HOME to exist, as the server tests make it.
        if let Some((_, codex_home)) = setup.env.iter().find(|(k, _)| k == "CODEX_HOME") {
            fs::create_dir_all(codex_home).map_err(io)?;
        }
        let home = transport::canonical_home(&setup.home).map_err(io)?;
        let mut setup = setup;
        for (key, value) in &mut setup.env {
            if key == "H7_HOME" {
                *value = home.to_string_lossy().into_owned();
            }
        }
        fs::write(home.join("config.toml"), &setup.config).map_err(io)?;
        let work = work_dir(&root.path);
        fs::create_dir_all(&work).map_err(io)?;
        let endpoint = transport::endpoint(&home);
        let sandbox = Sandbox {
            setup,
            home,
            endpoint,
            work,
            server: bins.server.clone(),
            child: None,
            root,
        };
        Ok(sandbox)
    }

    /// Starts the server (again).
    pub fn spawn(&mut self) -> Result<(), String> {
        let out = (fs::OpenOptions::new())
            .create(true)
            .append(true)
            .open(self.root.path.join("server.out"))
            .map_err(|e| e.to_string())?;
        let err = out.try_clone().map_err(|e| e.to_string())?;
        let mut command = Command::new(&self.server);
        for key in not_inherited() {
            command.env_remove(key);
        }
        command
            .envs(self.setup.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err);
        no_window(&mut command);
        let child = command
            .spawn()
            .map_err(|e| format!("{}: {e}", self.server.display()))?;
        self.child = Some(child);
        Ok(())
    }

    /// Waits for the server to exit, up to `limit`; kills it after that.
    pub fn wait_exit(&mut self, limit: Duration) -> bool {
        let Some(child) = self.child.as_mut() else {
            return true;
        };
        let deadline = Instant::now() + limit;
        loop {
            if let Ok(Some(_)) = child.try_wait() {
                self.child = None;
                return true;
            }
            if Instant::now() >= deadline {
                self.kill();
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    /// The last `n` lines of the server's log.
    pub fn log_tail(&self, n: usize) -> Vec<String> {
        let log = fs::read_to_string(self.home.join("server.log")).unwrap_or_default();
        let lines: Vec<&str> = log.lines().collect();
        let from = lines.len().saturating_sub(n);
        lines[from..].iter().map(|l| l.to_string()).collect()
    }

    /// Claude's stored chat `id` for `$WORK`, from `text` (with `$WORK`
    /// put in as a JSON string's content).
    pub fn store_chat(&self, id: &str, text: &str) -> Result<(), String> {
        let project = (self.setup.claude_dir.join("projects")).join(project_key(&self.work));
        fs::create_dir_all(&project).map_err(|e| e.to_string())?;
        let work = serde_json::to_string(&self.work.to_string_lossy()).unwrap_or_default();
        let work = work.trim_matches('"');
        fs::write(
            project.join(format!("{id}.jsonl")),
            text.replace("$WORK", work),
        )
        .map_err(|e| e.to_string())
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Refuses a request whose `cwd` is outside `work` (`$WORK`): the server
/// would open a thread there, and fake-claude writes its log in it. An
/// empty one (attaching by id) names no folder.
pub fn inside_work(work: &Path, request: &Value) -> Result<(), String> {
    if let Some(cwd) = request["cwd"].as_str()
        && !cwd.is_empty()
        && (!Path::new(cwd).starts_with(work)
            || Path::new(cwd)
                .components()
                .any(|c| c == std::path::Component::ParentDir))
    {
        return Err(format!("cwd {cwd} is outside $WORK"));
    }
    Ok(())
}

/// Claude's project folder name for a chat folder: every UTF-16 unit that
/// is not ASCII alphanumeric is `-`, as h7-history's `project_key`.
pub fn project_key(dir: &Path) -> String {
    (dir.to_string_lossy().encode_utf16())
        .map(|unit| match u8::try_from(unit) {
            Ok(byte) if byte.is_ascii_alphanumeric() => char::from(byte),
            _ => '-',
        })
        .collect()
}

#[cfg(windows)]
fn no_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn no_window(_: &mut Command) {}

/// A git repository at `dir` on `branch`, with no commits, and the
/// fixture fake-claude replays there.
pub fn make_repo(dir: &Path, branch: &str, fixture: &Path) -> Result<(), String> {
    let git = dir.join(".git");
    for sub in ["objects", "refs/heads"] {
        fs::create_dir_all(git.join(sub)).map_err(|e| e.to_string())?;
    }
    fs::write(git.join("HEAD"), format!("ref: refs/heads/{branch}\n"))
        .map_err(|e| e.to_string())?;
    fs::write(
        git.join("config"),
        "[core]\n\trepositoryformatversion = 0\n\tbare = false\n",
    )
    .map_err(|e| e.to_string())?;
    fs::copy(fixture, dir.join("fake-claude.jsonl")).map_err(|e| e.to_string())?;
    Ok(())
}

/// A fixture by name: next to the scenario, else in `qa/fixtures` or
/// h7-claude's test fixtures of a folder above it.
pub fn fixture(name: &str, scenario: &Path) -> Result<PathBuf, String> {
    let dir = scenario.parent().unwrap_or(Path::new("."));
    let here = dir.join(name);
    if here.is_file() {
        return Ok(here);
    }
    for above in dir.ancestors() {
        for place in ["qa/fixtures", "server/h7-claude/tests/fixtures"] {
            let path = above.join(place).join(name);
            if path.is_file() {
                return Ok(path);
            }
        }
    }
    Err(format!("no fixture {name} for {}", scenario.display()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_repo_has_its_branch_and_the_fixture() {
        let dir = std::env::temp_dir().join(format!("h7-qa-repo-{}", std::process::id()));
        let fixture = dir.with_extension("jsonl");
        fs::write(&fixture, "{}\n").unwrap();
        make_repo(&dir.join("alpha"), "fix/login", &fixture).unwrap();
        let head = fs::read_to_string(dir.join("alpha/.git/HEAD")).unwrap();
        assert_eq!(head, "ref: refs/heads/fix/login\n");
        assert!(dir.join("alpha/.git/refs/heads").is_dir());
        assert!(dir.join("alpha/fake-claude.jsonl").is_file());
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_file(&fixture);
    }

    #[test]
    fn timing_overrides_come_only_from_the_scenario() {
        let gone: Vec<&str> = not_inherited().collect();
        for key in [
            "H7_IDLE_TIMEOUT_MS",
            "H7_PLUGIN_BUDGET_MS",
            "H7_PLUGIN_CALL_WAIT_MS",
            "H7_OUTBOX_STALL_MS",
            "H7_FOLDER_IDLE_SECS",
            "H7_TEST_SEED",
            "H7_HOME",
        ] {
            assert!(gone.contains(&key), "{key} is inherited");
        }
        // A scenario may still set one.
        let env = BTreeMap::from([("H7_IDLE_TIMEOUT_MS".to_string(), "500".to_string())]);
        let setup = setup(
            Path::new("/tmp/h7-qa-x"),
            Path::new("/bin/fake-claude"),
            None,
            &env,
        )
        .unwrap();
        assert!(
            setup
                .env
                .iter()
                .any(|(k, v)| k == "H7_IDLE_TIMEOUT_MS" && v == "500")
        );
    }

    #[test]
    fn the_home_is_temp_and_claude_is_fake() {
        let root = Path::new("/tmp/h7-qa-x");
        let fake = Path::new("/bin/fake-claude");
        let mut config = toml::Table::new();
        config.insert("model".into(), toml::Value::String("haiku".into()));
        let setup = setup(root, fake, Some(&config), &BTreeMap::new()).unwrap();
        let parsed: toml::Table = toml::from_str(&setup.config).unwrap();
        assert_eq!(parsed["claude"].as_str(), Some("/bin/fake-claude"));
        assert_eq!(parsed["model"].as_str(), Some("haiku"));
        assert!(!parsed.contains_key("discord"));
        let env: BTreeMap<_, _> = setup.env.iter().cloned().collect();
        // All but H7_NOTIFY, which the sink outranks (and which the
        // server never gets from h7-qa's own environment).
        for key in OWN_ENV.iter().filter(|key| **key != "H7_NOTIFY") {
            assert!(env.contains_key(*key), "{key} is not set");
        }
        assert_eq!(
            (env["TZ"].as_str(), env["LANG"].as_str()),
            ("UTC", "C.UTF-8")
        );
        assert_eq!(
            parsed["backends"]["codex"]["program"].as_str(),
            Some("/bin/fake-claude")
        );
        for key in [
            "HOME",
            "USERPROFILE",
            "H7_HOME",
            "CLAUDE_CONFIG_DIR",
            "CODEX_HOME",
            "H7_LOCK_DIR",
            "H7_DISCORD_IPC",
            "H7_NOTIFY_SINK",
        ] {
            assert!(
                Path::new(&env[key]).starts_with(root),
                "{key} = {}",
                env[key]
            );
        }
        assert!(setup.home.starts_with(root));
    }

    #[test]
    fn a_config_setting_claude_is_refused() {
        let fake = Path::new("/bin/fake-claude");
        for key in ["claude", "discord"] {
            let mut config = toml::Table::new();
            config.insert(key.into(), toml::Value::String("x".into()));
            let error = setup(Path::new("/r"), fake, Some(&config), &BTreeMap::new()).unwrap_err();
            assert!(error.contains(key), "{error}");
        }
        let env = BTreeMap::from([("h7_home".to_string(), "/home/me/.h7".to_string())]);
        assert!(setup(Path::new("/r"), fake, None, &env).is_err());
    }

    fn config_of(text: &str) -> toml::Table {
        toml::from_str(text).unwrap()
    }

    #[test]
    fn a_backend_program_or_a_backend_with_no_fake_is_refused() {
        let fake = Path::new("/bin/fake-claude");
        let none = BTreeMap::new();
        for text in [
            "[backends.codex]\nenabled = true\nprogram = \"codex\"\n",
            "[backends.codex]\nprogram = \"/bin/fake-claude\"\n",
            "[backends.claude]\nprogram = \"/usr/bin/claude\"\n",
            "[backends.custom]\nkind = \"acp\"\ncommand = [\"agent\"]\n",
            "[backends.gemini]\nenabled = true\n",
            "[backends.custom]\nkind = \"acp\"\nenabled = true\n",
            "backends = 1\n",
            "[backends]\ncodex = true\n",
        ] {
            let config = config_of(text);
            let error = setup(Path::new("/r"), fake, Some(&config), &none);
            assert!(error.is_err(), "{text}");
        }
        let error = setup(
            Path::new("/r"),
            fake,
            Some(&config_of("[backends.codex]\nprogram = \"codex\"\n")),
            &none,
        )
        .unwrap_err();
        assert!(error.contains("backends.codex.program"), "{error}");
        let env = BTreeMap::from([("codex_home".to_string(), "/home/me/.codex".to_string())]);
        assert!(setup(Path::new("/r"), fake, None, &env).is_err());
    }

    #[test]
    fn an_enabled_codex_runs_fake_claude() {
        let fake = Path::new("/bin/fake-claude");
        let config = config_of(
            "default_backend = \"codex\"\n[backends.codex]\nenabled = true\n\
             [backends.gemini]\nenabled = false\n",
        );
        let setup = setup(Path::new("/r"), fake, Some(&config), &BTreeMap::new()).unwrap();
        let parsed: toml::Table = toml::from_str(&setup.config).unwrap();
        let codex = &parsed["backends"]["codex"];
        assert_eq!(codex["enabled"].as_bool(), Some(true));
        assert_eq!(codex["program"].as_str(), Some("/bin/fake-claude"));
        assert_eq!(parsed["default_backend"].as_str(), Some("codex"));
        assert!(
            !parsed["backends"]["gemini"]
                .as_table()
                .unwrap()
                .contains_key("program")
        );
    }

    #[test]
    fn a_test_clock_needs_a_testkit_server() {
        let env = |key: &str| BTreeMap::from([(key.to_string(), "1".to_string())]);
        assert_eq!(needs_testkit(&env("H7_TEST_CLOCK")), Some("H7_TEST_CLOCK"));
        assert_eq!(needs_testkit(&env("H7_PLUGIN_BUDGET_MS")), None);
        // Another case is refused: the server would not read it.
        let fake = Path::new("/bin/fake-claude");
        let why = setup(Path::new("/r"), fake, None, &env("h7_test_seed")).unwrap_err();
        assert!(why.contains("H7_TEST_SEED"), "{why}");
        assert!(setup(Path::new("/r"), fake, None, &env("H7_TEST_SEED")).is_ok());
    }

    #[test]
    fn a_tuning_variable_in_another_case_is_refused() {
        let env = |key: &str| BTreeMap::from([(key.to_string(), "1".to_string())]);
        let fake = Path::new("/bin/fake-claude");
        let why = setup(Path::new("/r"), fake, None, &env("h7_plugin_budget_ms")).unwrap_err();
        assert!(why.contains("H7_PLUGIN_BUDGET_MS"), "{why}");
        assert!(setup(Path::new("/r"), fake, None, &env("H7_PLUGIN_BUDGET_MS")).is_ok());
    }

    #[test]
    fn the_work_folder_is_inside_the_sandbox_home() {
        let bins = Bins {
            server: PathBuf::from("h7-server"),
            fake_claude: PathBuf::from("fake-claude"),
        };
        let fake = Path::new("/bin/fake-claude");
        let sandbox =
            Sandbox::start(&bins, |root| setup(root, fake, None, &BTreeMap::new())).unwrap();
        let env: BTreeMap<_, _> = sandbox.setup.env.iter().cloned().collect();
        for key in ["HOME", "USERPROFILE"] {
            let home = Path::new(&env[key]);
            assert!(sandbox.work.starts_with(home), "{key} = {}", home.display());
            assert_ne!(sandbox.work, home);
        }
        assert!(sandbox.work.is_dir());
    }

    #[test]
    fn a_project_key_counts_utf16_units_as_claude_code_does() {
        assert_eq!(project_key(Path::new("/a b/\u{1F600}")), "-a-b---");
    }

    #[test]
    fn a_temp_root_goes_unless_kept() {
        let root = TempRoot::new().unwrap();
        let path = root.path.clone();
        assert!(path.starts_with(std::env::temp_dir()));
        drop(root);
        assert!(!path.exists());
        let mut kept = TempRoot::new().unwrap();
        kept.keep = true;
        let path = kept.path.clone();
        drop(kept);
        assert!(path.exists());
        fs::remove_dir_all(path).unwrap();
    }
}
