//! `h7-server`: one per H7 home. It owns every session and serves clients
//! JSON lines over a local pipe (see `h7-protocol`). Sessions keep running
//! when clients go away; `server.stop` ends it.
//!
//! `h7-server --version` prints its version, and `h7-server
//! --registry-ref` the branch it was built from (the plugin registry's
//! default ref).
//! `h7-server --self-test [<dir>]` starts a server in a temporary home of
//! its own (made in `<dir>`), checks that it listens, stops it and deletes
//! that home (see [`self_test`]): `h7 update` runs it on a new build before
//! switching.
//! `h7-server seed [--reset] [--force] [name...]` installs the default
//! plugins into the H7 home and exits (see [`seed`]); the server seeds by
//! itself at every start.
//! `h7-server plugin-test <dir> [--json]` runs one plugin's specs in
//! temporary homes (see [`plugin_test`]).
//! `h7-server plugin new` and `h7-server plugin check` make and check a
//! plugin folder (see [`plugin_cmd`]).
//! `h7-server mcp --thread <id>` is a stdio MCP server for one thread,
//! started by a backend (see [`mcp`]).
//! `h7-server plugin tools [--offline <dir>]` installs the Luau toolchain
//! into `<home>/tools` (see [`toolchain`]).
//! `h7-server plugin dev <dir>` loads a plugin folder an author works on,
//! and `h7-server plugin play [dir]` makes a playground for one (see
//! [`plugin_cmd`]).
//! `h7-server plugin-migrate [--out <dir>] [dir]` rewrites a v1 plugin for
//! API v2 (see [`migrate`]).

mod backends;
mod bug;
mod commands;
mod conn;
mod crash;
mod debug_chrome;
mod debug_cmd;
mod debug_stats;
mod events;
mod git;
mod handoff;
mod health;
mod home_upgrade;
mod hub;
mod job;
mod kept;
mod listener;
mod lock;
mod lock_timing;
mod log;
mod mcp;
mod migrate;
mod net;
mod notify;
mod old_index;
mod pkg;
mod plugin_cmd;
mod plugin_test;
mod plugins;
mod plugins_v2;
mod presence;
mod requests;
mod seed;
mod services;
mod store_writer;
mod surfaces;
mod tap;
mod toolchain;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use h7_core::Core;
use h7_protocol::transport;
use tokio::sync::Notify;

use crate::hub::Hub;
use crate::listener::Listener;

fn main() -> ExitCode {
    // A plugin path, or a self-test's folder, need not be Unicode. Dispatch
    // these before converting arguments.
    let mut args = std::env::args_os();
    match args.nth(1) {
        Some(arg) if arg == "plugin-test" => return plugin_test::command(args),
        Some(arg) if arg == "plugin-check" => {
            return plugin_cmd::legacy_check(&args.collect::<Vec<_>>());
        }
        Some(arg) if arg == "plugin-migrate" => return migrate::command(args),
        Some(arg) if arg == "plugin" => {
            let rest: Vec<std::ffi::OsString> = args.collect();
            match rest.first().and_then(|verb| verb.to_str()) {
                Some("tools") => return toolchain::command(&rest[1..]),
                Some("dev") => return plugin_cmd::dev(&rest[1..]),
                Some("play") => return plugin_cmd::play(&rest[1..]),
                Some("pack") => return plugin_cmd::pack(&rest[1..]),
                Some("publish") => return plugin_cmd::publish(&rest[1..]),
                Some("consent") => return plugin_cmd::consent(&rest[1..]),
                _ => {}
            }
            if let Some(code) = plugin_cmd::command(&rest) {
                return code;
            }
        }
        Some(arg) if arg == "--self-test" => return self_test(args.next().map(PathBuf::from)),
        _ => {}
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("seed") => return seed_command(&args[1..]),
        Some("bug") => return bug_command(&args[1..]),
        // Hidden: stdin scrubbed to stdout, for tools (drift reports).
        Some("scrub") => return scrub_command(&args[1..]),
        Some("config") => return config_command(&args[1..]),
        Some("plugin") => return plugin_command(&args[1..]),
        Some("debug") => return debug_cmd::command(&args[1..]),
        // Started by a backend, for one thread: a stdio MCP server.
        Some("mcp") => return mcp::command(&args[1..]),
        Some("--version" | "-V") => {
            // A testkit build says so: a release must never be one.
            let testkit = if h7_core::testkit::ON { "+testkit" } else { "" };
            println!("h7-server {}{testkit}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some("--registry-ref") => {
            println!("{}", pkg::REGISTRY_REF);
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    let home = match transport::canonical_home(&transport::resolve_home()) {
        Ok(home) => home,
        Err(e) => {
            eprintln!("h7-server: cannot use the H7 home: {e}");
            return ExitCode::FAILURE;
        }
    };
    start(&home, false)
}

/// `h7-server --self-test [<dir>]`: a server starts in a new temporary home
/// (never `H7_HOME`) made in `dir`, as it would in the H7 home, and stops as
/// soon as it listens. That home is then deleted. Prints `self-test ok` when
/// all went well. Without `dir`, the home is made in `/tmp` on Unix (a
/// socket path must be short: a macOS `TMPDIR` is too long) and in the temp
/// folder on Windows.
fn self_test(dir: Option<PathBuf>) -> ExitCode {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let parent = dir.unwrap_or_else(self_test_dir);
    let made = parent.join(format!("h7st-{}-{nanos:08x}", std::process::id()));
    if let Err(e) = private_dir(&made) {
        eprintln!("h7-server: cannot make {}: {e}", made.display());
        return ExitCode::FAILURE;
    }
    let code = match transport::canonical_home(&made) {
        Ok(home) => start(&home, true),
        Err(e) => {
            eprintln!("h7-server: cannot use {}: {e}", made.display());
            ExitCode::FAILURE
        }
    };
    // Windows may hold a file of it a moment longer (an antivirus scan).
    let mut removed = fs::remove_dir_all(&made);
    for _ in 0..20 {
        if removed.is_ok() || !made.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
        removed = fs::remove_dir_all(&made);
    }
    if let Err(e) = removed {
        eprintln!("h7-server: cannot delete {}: {e}", made.display());
    }
    if code == ExitCode::SUCCESS {
        println!("h7-server {}: self-test ok", env!("CARGO_PKG_VERSION"));
    }
    code
}

/// Starts the server for `home` and serves until it is stopped. A
/// `self_test` server stops as soon as it listens, and leaves no log and no
/// working folder in `home`, so that home can be deleted.
fn start(home: &Path, self_test: bool) -> ExitCode {
    private_home(home);
    if !self_test {
        log::init(home);
    }
    h7_claude::set_log(|text| log::write(text));
    h7_claude::set_line_tap(tap::claude_line);
    h7_lua::stats::set_tap(tap::plugin_entry);
    h7_core::testkit::set_home(home);
    // A panic from here on leaves a record in <home>/crashes.
    crash::install_hook(home.to_path_buf());
    // The home is this server's before anything in it changes.
    let endpoint = transport::endpoint(home);
    let _lock = match lock::take(home, &endpoint, lock::WAIT) {
        Ok(Ok(lock)) => lock,
        Ok(Err(lock::Refused::Served)) => {
            return fail(format!("another server listens on {}", endpoint.display()));
        }
        Ok(Err(lock::Refused::Held)) => {
            return fail(format!("another server holds {}", home.display()));
        }
        Err(e) => return fail(format!("cannot lock {}: {e}", home.display())),
    };
    // MCP config files a crashed server left: their tokens died with it.
    if let Err(e) = mcp::config::clear(&mcp::config::dir(home)) {
        log::write(format!("cannot clear the old MCP config files: {e}"));
    }
    // The server outlives the window that started it: it does not keep
    // that window's folder as its own (on Windows that folder could not be
    // deleted or renamed while the server runs).
    // A self-test keeps its own, or its home could not be deleted.
    if !self_test && let Err(e) = std::env::set_current_dir(home) {
        log::write(format!("cannot work in {}: {e}", home.display()));
    }
    // What a client asks this server to prove it knows (see `transport`).
    let key: Arc<str> = match transport::server_key(home) {
        Ok(key) => key.into(),
        Err(e) => return fail(format!("cannot read the server key: {e}")),
    };
    job::contain_children();
    // A 0.4 home's plugins move aside before the defaults are seeded.
    let upgraded = match home_upgrade::upgrade(home) {
        Ok(done) => done,
        Err(e) => {
            log::write(format!("cannot upgrade the 0.4 home: {e}"));
            home_upgrade::Upgraded::default()
        }
    };
    (upgraded.log.iter().chain(&upgraded.notices)).for_each(|line| log::write(line.clone()));
    // Seeding a 0.4 home before it is upgraded would pass this H7's
    // defaults off as 0.4's, and the next start would not upgrade it.
    if upgraded.wait {
        log::write("default plugins: not installed until the 0.4 home is upgraded");
    } else {
        match seed::seed_at_start(home) {
            Ok(report) => report
                .into_iter()
                .for_each(|line| log::write(format!("default plugins: {line}"))),
            Err(e) => log::write(format!("cannot install the default plugins: {e}")),
        }
    }
    match old_index::purge(home) {
        Ok(true) => log::write("deleted the chat search index: search was removed in 0.5.0"),
        Ok(false) => {}
        Err(e) => log::write(format!("cannot delete the old chat search index: {e}")),
    }
    if let Err(e) = install_types(home) {
        log::write(format!(
            "cannot install the plugin type bundles in types/: {e}"
        ));
    }
    // Threads' git runs them only once they are all there.
    if let Err(e) = h7_core::git_hooks::install(home) {
        log::write(format!("cannot install the git hooks: {e}"));
    }
    // A self-test never lists the user's Claude chats: its Claude folder is
    // in its own home (and does not exist).
    let core = if self_test {
        Core::new(
            home.to_path_buf(),
            home.join("claude"),
            Arc::new(backends::Drivers),
        )
    } else {
        Core::with_home(home.to_path_buf(), Arc::new(backends::Drivers))
    };
    let core = match core {
        Ok(core) => core,
        Err(e) => return fail(format!("cannot read the config: {e}")),
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build();
    match runtime {
        Ok(runtime) => {
            let code = runtime.block_on(serve(home, core, key, self_test, upgraded.notices));
            // A request handler stuck on the blocking pool must not keep
            // a stopped server alive.
            runtime.shutdown_timeout(Duration::from_secs(5));
            code
        }
        Err(e) => fail(format!("cannot start: {e}")),
    }
}

/// The plugin type bundles [`install_types`] writes in `<home>/types`.
pub(crate) const TYPE_BUNDLES: [(&str, &str); 2] = [
    ("h7.d.luau", h7_api::TYPES),
    ("h7-test.d.luau", h7_api::TEST_TYPES),
];

/// Installs this server's plugin type bundles for luau-lsp, `h7 plugin
/// check` and editors ([`TYPE_BUNDLES`]). Leaves an up-to-date file alone
/// so a restart does not trigger a reload.
fn install_types(home: &Path) -> io::Result<()> {
    let dir = home.join("types");
    for (name, types) in TYPE_BUNDLES {
        let path = dir.join(name);
        match fs::read(&path) {
            Ok(bytes) if bytes == types.as_bytes() => continue,
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => fs::create_dir_all(&dir)?,
            Err(e) => return Err(e),
        }
        h7_core::write_replacing(&path, types.as_bytes())?;
    }
    Ok(())
}

/// `notices`: what the first window on a thread hears (the 0.4 home's
/// upgrade).
async fn serve(
    home: &Path,
    core: Core,
    key: Arc<str>,
    self_test: bool,
    notices: Vec<String>,
) -> ExitCode {
    // A new epoch, written before anything is held or served: no id this
    // server gives was an earlier server's. One that cannot be written
    // stops the start, or the next server would give the same ids again.
    let held = match kept::start(home) {
        Ok(held) => held,
        Err(e) => {
            return fail(format!(
                "cannot start: {e}. Make sure H7 can read and write the files in {} and the disk is not full, then start it again; do not delete its thread lists, they name your threads",
                home.display()
            ));
        }
    };
    let endpoint = transport::endpoint(home);
    // The home's lock is held: nobody else binds or cleans up the pipe.
    let mut listener = match Listener::bind(&endpoint) {
        Ok(Some(listener)) => listener,
        Ok(None) => {
            return fail(format!(
                "{} is taken: another server, or another program, has it",
                endpoint.display()
            ));
        }
        Err(e) => return fail(format!("cannot listen on {}: {e}", endpoint.display())),
    };
    // A last server that ended without a clean stop is recorded.
    if let Some(path) = crash::started(home) {
        log::write(format!(
            "the last server ended without a clean stop: {}",
            path.display()
        ));
    }
    let stores = h7_lua::StoreBook::new(home);
    let writer = match store_writer::StoreWriter::start(stores.clone()) {
        Ok(writer) => writer,
        Err(e) => return fail(format!("cannot start the plugin store writer: {e}")),
    };
    log::write(format!(
        "h7-server {} listening on {} (pid {})",
        env!("CARGO_PKG_VERSION"),
        endpoint.display(),
        std::process::id()
    ));
    // Kept for the server's life: dropping a JoinHandle does not stop it.
    // A self-test writes no trace: it would land outside its home.
    let _trace = if self_test { None } else { tap::trace_to_dir() };
    // A change to chats.json or config.toml that finds the disk full
    // waits in memory.
    core.keep_unwritten_chats();
    core.keep_unwritten_config();
    let hub = Hub::new(core, &held, stores);
    hub.warn_first_window(notices);
    // A full disk is said once, and once more when there is room again;
    // at once if a write before this one (run.state) found it full.
    let disk = Arc::downgrade(&hub);
    h7_core::atomic::on_change(move || {
        if let Some(hub) = disk.upgrade() {
            hub.disk_changed();
        }
    });
    // The last server's threads are back before any client is served: one
    // that reopens its chat, or its thread by id, finds it as it was.
    // Clients that connect meanwhile wait.
    let reopening = Arc::clone(&hub);
    // A self-test never runs `claude` (to ask what it can do).
    let probe = !self_test;
    // A panic there fails a self-test: the build is broken. A real server
    // logs it and serves what it has.
    let reopened =
        tokio::task::spawn_blocking(move || reopening.reopen(held.threads, held.closed, probe))
            .await;
    if let Err(e) = reopened {
        if self_test {
            return fail(format!("reopening the last threads failed: {e}"));
        }
        log::write(format!("reopening the last threads failed: {e}"));
    }
    let stop = Arc::new(Notify::new());
    // A self-test has seen all it needed: the server is ready to serve.
    if self_test {
        stop.notify_one();
    }
    let mut failing = Failing::default();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(stream) => {
                    failing.succeeded();
                    tokio::spawn(conn::serve(
                        stream,
                        Arc::clone(&hub),
                        Arc::clone(&stop),
                        Arc::clone(&key),
                    ));
                }
                Err(e) => {
                    // One that keeps failing (too many open files) would
                    // spin and fill the log: wait, and log it now and then.
                    let (wait, line) = failing.failed(&e.to_string(), Instant::now());
                    if let Some(line) = line {
                        log::write(line);
                    }
                    tokio::select! {
                        _ = tokio::time::sleep(wait) => {}
                        _ = stop.notified() => break,
                    }
                }
            },
            _ = stop.notified() => break,
        }
    }
    log::write("stopping");
    let bound = listener.close();
    let shut = tokio::task::spawn_blocking(move || hub.shutdown()).await;
    let saved = writer.drain();
    bound.cleanup();
    crash::stopped(home);
    let kept = match shut {
        Ok(kept) => kept,
        Err(e) => return fail(format!("stopping failed: {e}")),
    };
    // Some threads, chat names or plugin data did not reach the disk.
    if !kept || !saved {
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// Accept errors in a row: each waits longer (up to [`Failing::MAX`]), and
/// the same error is logged at most once a [`Failing::LOG_EVERY`].
#[derive(Default)]
struct Failing {
    /// The next wait; none after a success.
    wait: Option<Duration>,
    /// The error last logged, and when.
    logged: Option<(String, Instant)>,
    /// How often it came since.
    repeats: u64,
}

impl Failing {
    const FIRST: Duration = Duration::from_millis(50);
    const MAX: Duration = Duration::from_secs(1);
    const LOG_EVERY: Duration = Duration::from_secs(60);

    /// An accept failed with `error`: how long to wait, and a line to log.
    fn failed(&mut self, error: &str, now: Instant) -> (Duration, Option<String>) {
        let wait = self.wait.unwrap_or(Self::FIRST);
        self.wait = Some((wait * 2).min(Self::MAX));
        let line = match &self.logged {
            Some((last, at)) if last == error && now.duration_since(*at) < Self::LOG_EVERY => {
                self.repeats += 1;
                None
            }
            _ => {
                let again = match self.repeats {
                    0 => String::new(),
                    n => format!(" (the last error came {n} more times)"),
                };
                self.logged = Some((error.to_string(), now));
                self.repeats = 0;
                Some(format!("accept failed: {error}{again}"))
            }
        };
        (wait, line)
    }

    fn succeeded(&mut self) {
        self.wait = None;
    }
}

/// `h7-server plugin allow <name> <permission>`: lets a plugin of the
/// user's plugin folder use a permission without asking, as answering its
/// question "yes, always" does. Only from a shell: `/plugin` in the app
/// refuses it, so a plugin cannot grant itself (or another) a permission.
fn plugin_command(args: &[String]) -> ExitCode {
    // `h7 plugin install` and `update`: from the signed index.
    if matches!(args.first().map(String::as_str), Some("install" | "update")) {
        return pkg::commands::command(args);
    }
    let usage = format!(
        "usage: h7-server plugin allow <name> <permission> | tools [--offline <dir>]\n       {}",
        plugin_cmd::USAGE.replace("usage: ", "")
    );
    let [verb, name, permission] = args else {
        eprintln!("{usage}");
        return ExitCode::from(2);
    };
    if verb != "allow" || !allow_word(name) {
        eprintln!("{usage}");
        return ExitCode::from(2);
    }
    let Some(permission) = allowable(permission) else {
        let plain: Vec<&str> = (h7_manifest::services::keys())
            .filter(|k| allowable(k).is_some())
            .collect();
        eprintln!(
            "h7-server: {permission} is not a permission (they are {}, run:<program> and network:<host>)",
            plain.join(", ")
        );
        return ExitCode::from(2);
    };
    let permission = permission.as_str();
    let home = match transport::canonical_home(&transport::resolve_home()) {
        Ok(home) => home,
        Err(e) => {
            eprintln!("h7-server: cannot use the H7 home: {e}");
            return ExitCode::FAILURE;
        }
    };
    let core = match Core::with_home(home, Arc::new(backends::Drivers)) {
        Ok(core) => core,
        Err(e) => {
            eprintln!("h7-server: cannot read the config: {e}");
            return ExitCode::FAILURE;
        }
    };
    match core.allow_plugin(name, permission) {
        Ok(()) => {
            println!("{name} may use {permission} (config.toml, [plugins.allowed])");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("h7-server: {e}");
            ExitCode::FAILURE
        }
    }
}

/// A plugin name `h7-server plugin allow` takes.
fn allow_word(w: &str) -> bool {
    !w.is_empty()
        && w.len() <= 64
        && (w.chars()).all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// The grant to save for `permission`, if the user can let a plugin have
/// it: a service from the registry ([`h7_manifest::services`]) declared with
/// a reason, `run:<program>` or `network:<host>` (never `run` or `network`
/// alone). The host is saved normalized, as the runtime looks it up.
fn allowable(permission: &str) -> Option<String> {
    use h7_manifest::services::{self, Form};
    match permission.split_once(':') {
        Some(("run", program)) => {
            h7_manifest::program_name(program).then(|| permission.to_string())
        }
        Some(("network", host)) => {
            (h7_manifest::hosts::normalize_host(host).ok()).map(|host| format!("network:{host}"))
        }
        Some(_) => None,
        None => (services::get(permission))
            .filter(|s| s.form == Form::Reason)
            .map(|s| s.key.to_string()),
    }
}

/// `h7-server scrub [--json] [--name NAME]...`: stdin, scrubbed, to stdout.
/// With `--json`, stdin is one JSON value and only its strings change.
/// Nothing is written unless all of it was scrubbed.
/// `h7-server bug ...` (`h7 bug`): see [`bug`].
fn bug_command(args: &[String]) -> ExitCode {
    match transport::canonical_home(&transport::resolve_home()) {
        Ok(home) => bug::run(&home, args),
        Err(e) => {
            eprintln!("h7 bug: cannot use the H7 home: {e}");
            ExitCode::FAILURE
        }
    }
}

fn scrub_command(args: &[String]) -> ExitCode {
    use std::io::{Read, Write};
    let mut json = false;
    let mut names = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match (arg.as_str(), args.as_slice().first()) {
            ("--json", _) => json = true,
            ("--name", Some(name)) => {
                names.push(name.clone());
                args.next();
            }
            _ => {
                eprintln!("usage: h7-server scrub [--json] [--name NAME]...");
                return ExitCode::from(2);
            }
        }
    }
    let mut input = String::new();
    if let Err(e) = std::io::stdin().read_to_string(&mut input) {
        eprintln!("h7-server scrub: cannot read stdin: {e}");
        return ExitCode::FAILURE;
    }
    let out = h7_lua::Scrubber::new()
        .map_err(|e| e.to_string())
        .and_then(|s| {
            if json {
                let mut value: serde_json::Value =
                    serde_json::from_str(&input).map_err(|e| format!("not JSON: {e}"))?;
                s.scrub_json(&mut value, &names)
                    .map_err(|e| e.to_string())?;
                Ok(format!("{value}\n"))
            } else {
                s.scrub(&input, &names).map_err(|e| e.to_string())
            }
        });
    match out {
        Ok(text) => match std::io::stdout().write_all(text.as_bytes()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::FAILURE,
        },
        Err(e) => {
            eprintln!("h7-server scrub: {e}");
            ExitCode::FAILURE
        }
    }
}

const CONFIG_USAGE: &str = "usage: h7-server config get <key> | set <key> <value> | unset <key>";

/// `h7-server config`: reads and writes `config.toml` by dotted key, keeping
/// its comments.
fn config_command(args: &[String]) -> ExitCode {
    use h7_core::config;
    let home = match transport::canonical_home(&transport::resolve_home()) {
        Ok(home) => home,
        Err(e) => {
            eprintln!("h7-server: cannot use the H7 home: {e}");
            return ExitCode::FAILURE;
        }
    };
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let key_of = |key: &str| config::split_key(key).filter(|k| !k.is_empty());
    let done = match args[..] {
        ["get", key] => {
            let Some(key) = key_of(key) else {
                eprintln!("h7-server: not a key: {key}");
                return ExitCode::from(2);
            };
            let parts: Vec<&str> = key.iter().map(String::as_str).collect();
            match config::get(&home, &parts) {
                // A table prints inline, so it can be set back as it is.
                Ok(Some(value)) => {
                    println!("{value}");
                    Ok(())
                }
                Ok(None) => return ExitCode::from(1),
                Err(e) => Err(e),
            }
        }
        ["set", key, value] => {
            let Some(key) = key_of(key) else {
                eprintln!("h7-server: not a key: {key}");
                return ExitCode::from(2);
            };
            let parts: Vec<&str> = key.iter().map(String::as_str).collect();
            config::set(&home, &parts, Some(config::parse_value(value)), None).map(|_| ())
        }
        ["unset", key] => {
            let Some(key) = key_of(key) else {
                eprintln!("h7-server: not a key: {key}");
                return ExitCode::from(2);
            };
            let parts: Vec<&str> = key.iter().map(String::as_str).collect();
            config::set(&home, &parts, None, None).map(|_| ())
        }
        _ => {
            eprintln!("{CONFIG_USAGE}");
            return ExitCode::from(2);
        }
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("h7-server: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `h7-server seed [--reset] [--force] [name...]`: installs the default
/// plugins (as at every start), or with `--reset` brings them back as
/// shipped. Prints what it did.
fn seed_command(args: &[String]) -> ExitCode {
    let mut reset = false;
    let mut force = false;
    let mut names = Vec::new();
    for arg in args {
        match arg.as_str() {
            "--reset" => reset = true,
            "--force" => force = true,
            other if other.starts_with('-') => {
                eprintln!("usage: h7-server seed [--reset] [--force] [name...]");
                return ExitCode::from(2);
            }
            name => names.push(name.to_string()),
        }
    }
    let home = match transport::canonical_home(&transport::resolve_home()) {
        Ok(home) => home,
        Err(e) => {
            eprintln!("h7-server: cannot use the H7 home: {e}");
            return ExitCode::FAILURE;
        }
    };
    // An update runs the new version's `seed` before its first server
    // start (h7up), as does `h7 plugin`: a 0.4 home is upgraded first, as
    // at a start, or seeding would pass this H7's defaults off as 0.4's.
    let upgraded = match home_upgrade::upgrade(&home) {
        Ok(done) => done,
        Err(e) => {
            eprintln!("h7-server: cannot upgrade the 0.4 home: {e}");
            return ExitCode::FAILURE;
        }
    };
    upgraded.log.iter().for_each(|line| println!("{line}"));
    if upgraded.wait {
        upgraded
            .notices
            .iter()
            .for_each(|line| eprintln!("h7-server: {line}"));
        eprintln!(
            "h7-server: the default plugins are not installed until the 0.4 home is upgraded; \
             the server tries again when it starts"
        );
        return ExitCode::FAILURE;
    }
    let report = if reset || !names.is_empty() || force {
        seed::reset(&home, &names, force)
    } else {
        seed::seed(&home)
    };
    match report {
        Ok(report) => {
            for line in report {
                println!("{line}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("h7-server: {e}");
            ExitCode::FAILURE
        }
    }
}

fn fail(text: String) -> ExitCode {
    log::write(&text);
    eprintln!("h7-server: {text}");
    ExitCode::FAILURE
}

/// Where a self-test makes its home when it is not told.
fn self_test_dir() -> PathBuf {
    if cfg!(unix) {
        PathBuf::from("/tmp")
    } else {
        std::env::temp_dir()
    }
}

/// Makes a new folder only this user can open; one already there is an
/// error, so nobody else's folder (or link) is taken for it.
fn private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(not(unix))]
    fs::create_dir(path)
}

/// On Unix, a home other users may enter (made by an older H7, which left
/// its mode to the umask) is made the owner's only: it holds the socket,
/// the server key and the log.
fn private_home(home: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let Ok(meta) = std::fs::metadata(home) else {
            return;
        };
        let mode = meta.permissions().mode();
        if mode & 0o077 != 0 {
            let _ = std::fs::set_permissions(home, std::fs::Permissions::from_mode(mode & 0o700));
        }
    }
    #[cfg(not(unix))]
    let _ = home;
}

#[cfg(test)]
mod tests {
    use super::*;

    // The registry, the manifest's known keys and this allow list are one
    // set (the manifest side is h7-manifest's tests/services.rs).
    #[test]
    fn plugin_allow_takes_exactly_the_registry() {
        use h7_manifest::services::{self, Form};
        for s in services::SERVICES {
            let plain = allowable(s.key);
            assert_eq!(plain.is_some(), s.form == Form::Reason, "{}", s.key);
        }
        let listed: Vec<&str> = (services::SERVICES.iter())
            .filter(|s| s.form != Form::Reason)
            .map(|s| s.key)
            .collect();
        assert_eq!(listed, ["run", "network"]);
        assert_eq!(allowable("run:git").as_deref(), Some("run:git"));
        assert_eq!(
            allowable("network:API.GitHub.com").as_deref(),
            Some("network:api.github.com")
        );
        for other in [
            "run:",
            "run:a b",
            "run:.git",
            "run:-git",
            "network",
            "network:",
            "network:*",
            "network:a/b",
            "index",
            "context",
            "steer",
            "model:x",
            "",
        ] {
            assert_eq!(allowable(other), None, "{other}");
        }
    }

    // `plugin allow` saved `network:<host>` as typed, or refused it, while
    // the runtime looks up `network:` and the manifest's normalized host.
    #[test]
    fn plugin_allow_saves_hosts_as_the_runtime_looks_them_up() {
        let text = "schema = 2\nname = \"probe\"\nversion = \"0.1.0\"\n\
            description = \"t\"\n[h7]\napi = \"^1\"\n[permissions]\n\
            network = { hosts = [\"API.GitHub.com\", \"http://LocalHost:8080\"] }\n";
        let m = h7_manifest::parse(text, "plugin.toml").unwrap_or_else(|p| panic!("{p:?}"));
        let hosts = &m.permissions.network.as_ref().expect("hosts").items;
        assert_eq!(hosts.len(), 2);
        for (typed, host) in ["api.github.COM", "http://localhost:8080"]
            .iter()
            .zip(hosts)
        {
            let saved = allowable(&format!("network:{typed}"));
            assert_eq!(saved, Some(format!("network:{host}")));
        }
    }

    // `plugin allow` took `run:.git`, a program the manifest refuses; the
    // runtime and the `--! run:` readers took `-helper`, which no grant
    // could allow. Every layer takes the same programs.
    #[test]
    fn plugin_allow_takes_the_programs_the_manifest_takes() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("probe.luau");
        for program in [
            "git",
            "_x",
            "a.b-c",
            "9p",
            ".git",
            "-git",
            "--version",
            "a|b",
            "",
        ] {
            let takes = h7_manifest::program_name(program);
            let allowed = allowable(&format!("run:{program}")).is_some();
            assert_eq!(allowed, takes, "plugin allow: {program}");
            assert_eq!(h7_core::run::bare(program), takes, "runtime: {program}");
            let header = format!("--! permissions: run\n--! run: {program}\nreturn {{}}\n");
            let runtime = h7_lua::declared_runs(&header);
            assert_eq!(runtime.contains(program), takes, "h7-lua header: {program}");
            fs::write(&file, &header)?;
            let m = h7_manifest::parse_loose(&file).unwrap_or_else(|p| panic!("{p:?}"));
            let listed = m.permissions.run.as_ref().map(|r| r.items.clone());
            assert_eq!(
                listed.unwrap_or_default().iter().any(|p| p == program),
                takes,
                "manifest header: {program}"
            );
        }
        Ok(())
    }

    #[test]
    fn plugin_types_are_written_only_when_missing_or_changed() -> io::Result<()> {
        let home = tempfile::tempdir()?;
        install_types(home.path())?;
        for (name, types) in TYPE_BUNDLES {
            let path = home.path().join("types").join(name);
            assert_eq!(fs::read_to_string(&path)?, types, "{name}");

            // Backdate the file so even a fast rewrite would be visible.
            fs::OpenOptions::new()
                .write(true)
                .open(&path)?
                .set_modified(std::time::SystemTime::now() - Duration::from_secs(3600))?;
            let modified = fs::metadata(&path)?.modified()?;
            install_types(home.path())?;
            assert_eq!(fs::metadata(&path)?.modified()?, modified, "{name}");

            fs::write(&path, "old definitions")?;
            install_types(home.path())?;
            assert_eq!(fs::read_to_string(&path)?, types, "{name}");
        }
        Ok(())
    }

    // The release installed the v1 definitions (h7-lua's) and no test
    // bundle, so `h7 plugin check` failed on every schema-3 plugin.
    #[test]
    fn the_installed_types_are_the_plugin_api_v2_bundles() -> io::Result<()> {
        let home = tempfile::tempdir()?;
        install_types(home.path())?;
        let types = home.path().join("types");
        let main = fs::read_to_string(types.join("h7.d.luau"))?;
        let test = fs::read_to_string(types.join("h7-test.d.luau"))?;
        assert_ne!(main, h7_lua::TYPES);
        for text in [&main, &test] {
            assert!(text.contains("@generated by devtools/apigen from apis/"));
        }
        assert!(main.contains("declare extern type Storage with"));
        assert!(!main.contains("declare H7Test"));
        assert!(test.contains("declare H7Test"));
        Ok(())
    }

    // An accept that kept failing was retried at once, forever, with a log
    // line each time.
    #[test]
    fn accept_errors_wait_longer_and_are_logged_now_and_then() {
        let mut failing = Failing::default();
        let start = Instant::now();
        let mut waits = Vec::new();
        let mut lines = Vec::new();
        for n in 0..7 {
            let (wait, line) =
                failing.failed("too many open files", start + Duration::from_secs(n));
            waits.push(wait.as_millis());
            lines.extend(line);
        }
        assert_eq!(waits, [50, 100, 200, 400, 800, 1000, 1000]);
        assert_eq!(lines, ["accept failed: too many open files"]);
        let (_, line) = failing.failed("too many open files", start + Duration::from_secs(70));
        assert_eq!(
            line.as_deref(),
            Some("accept failed: too many open files (the last error came 6 more times)")
        );
        let (_, line) = failing.failed("another", start + Duration::from_secs(71));
        assert_eq!(line.as_deref(), Some("accept failed: another"));
        failing.succeeded();
        assert_eq!(failing.failed("again", start).0, Failing::FIRST);
    }
}
