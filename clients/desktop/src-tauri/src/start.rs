//! Connecting: start h7-server if nothing listens yet (the TUI's
//! `connection/start.ts`).

use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime};

use h7_client::Client;
use tokio::time::Instant;

use crate::address::Address;
use crate::error::{Kind, OpenError};
use crate::search_path::{self, Found};

/// How long to wait for a server that was just started, while it runs. A
/// new server first waits up to 15 s for the one stopping before it to let
/// go of the home (h7-server's lock::WAIT), so this is longer than that.
pub const START_TIMEOUT: Duration = Duration::from_secs(20);
const RETRY: Duration = Duration::from_millis(100);

/// The app's id (`identifier` in tauri.conf.json), and the variable that
/// makes the server's notifications this app's on macOS: they have its name
/// and icon, and a click on one opens it, not Terminal (h7-notify's
/// `APP_ENV`).
const APP_ID: &str = "lol.adam.h7";
const NOTIFY_APP: &str = "H7_NOTIFY_APP";

/// The most of the log's end read for its last line.
const LOG_TAIL: u64 = 64 * 1024;

/// The server to start: `H7_SERVER`, else the installed H7's (the version
/// `<home>/current` names, see tools/h7up/core.py), else `h7-server` next
/// to this executable.
pub fn server_path(home: &Path) -> Result<PathBuf, OpenError> {
    let set = std::env::var_os("H7_SERVER").filter(|v| !v.is_empty());
    let exe = std::env::current_exe().ok();
    find_server(
        set.map(PathBuf::from),
        home,
        exe.as_deref().and_then(Path::parent),
    )
}

fn find_server(
    set: Option<PathBuf>,
    home: &Path,
    beside: Option<&Path>,
) -> Result<PathBuf, OpenError> {
    find_server_named(set, home, beside, &["h7-server"])
}

/// `find_server` for the first of `names` found in each place: the
/// installed H7's, then beside this executable.
pub(crate) fn find_server_named(
    set: Option<PathBuf>,
    home: &Path,
    beside: Option<&Path>,
    names: &[&str],
) -> Result<PathBuf, OpenError> {
    if let Some(path) = set {
        // A bare name (no folder) is looked up on PATH.
        if path.components().count() > 1 && !path.is_file() {
            return Err(OpenError::failed(format!(
                "h7-server not found at {} (H7_SERVER)",
                path.display()
            )));
        }
        // A relative path would be looked for in the folder the server
        // starts in (`command`), not in this one.
        if path.components().count() > 1 {
            return std::path::absolute(&path)
                .map_err(|e| OpenError::failed(format!("cannot use {}: {e}", path.display())));
        }
        return Ok(path);
    }
    let names: Vec<String> = (names.iter())
        .map(|name| format!("{name}{}", std::env::consts::EXE_SUFFIX))
        .collect();
    let installed = fs::read_to_string(home.join("current"))
        .ok()
        .map(|version| version.trim().to_string())
        .filter(|version| !version.is_empty())
        .map(|version| home.join("versions").join(version));
    (installed.into_iter().chain(beside.map(Path::to_path_buf)))
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|path| path.is_file())
        .ok_or_else(|| {
            OpenError::failed(format!(
                "h7-server not found: no H7 is installed in {}. Install it as \
                 github.com/hkfe/h7 says, then try again (or set H7_SERVER)",
                home.display()
            ))
        })
}

/// How to start `path` for `home`: hidden, and apart from this app, so
/// closing the app never ends it.
pub fn command(path: &Path, home: &Path) -> Command {
    let mut command = Command::new(path);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // The machine's one server runs in the home folder, not in the folder
    // the app was started from: it would keep that folder locked on
    // Windows for as long as it lives.
    if let Some(dir) = std::env::home_dir().filter(|dir| dir.is_dir()) {
        command.current_dir(dir);
    }
    // A relative H7_HOME would name another folder from there.
    if std::env::var_os("H7_HOME").is_some_and(|v| !v.is_empty()) {
        command.env("H7_HOME", home);
    }
    // A session of its own, without the terminal the app may have been
    // started from: what the server runs must not stop to ask there.
    #[cfg(unix)]
    own_session(&mut command);
    #[cfg(windows)]
    {
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::os::windows::process::CommandExt::creation_flags(
            &mut command,
            DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW,
        );
    }
    command
}

/// Whether `exe` is the program of a macOS app: only one of those can
/// notifications come from, not a build run from its target folder.
fn in_app(exe: &Path) -> bool {
    let dir = exe.parent().filter(|dir| dir.ends_with("Contents/MacOS"));
    dir.and_then(|dir| dir.ancestors().nth(2))
        .is_some_and(|app| app.extension().is_some_and(|e| e == "app"))
}

/// Runs `command` in a session of its own, which has no terminal.
#[cfg(unix)]
pub(crate) fn own_session(command: &mut Command) {
    // SAFETY: setsid is async-signal-safe, and nothing else runs between
    // fork and exec.
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(command, || match libc::setsid() {
            -1 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        });
    }
}

/// Keeps this app's own output from the server: on Windows a child gets
/// every handle marked inheritable, and whoever reads the app's output to
/// its end would wait for as long as the server lives.
#[cfg(windows)]
fn keep_own_output() {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    for handle in [
        io::stdin().as_raw_handle(),
        io::stdout().as_raw_handle(),
        io::stderr().as_raw_handle(),
    ] {
        if !handle.is_null() {
            // SAFETY: a call on this process's own handle; it fails on one
            // that is not valid, which then is not inherited either.
            unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
        }
    }
}

/// A server that was started: why it exited, once it has.
pub(crate) struct Started {
    exit: Arc<OnceLock<String>>,
}

impl Started {
    /// Why it exited; none while it runs.
    pub(crate) fn exited(&self) -> Option<&String> {
        self.exit.get()
    }
}

pub(crate) fn start(mut command: Command) -> Result<Started, OpenError> {
    let path = PathBuf::from(command.get_program());
    let cannot = |e: io::Error| OpenError::failed(format!("cannot start {}: {e}", path.display()));
    #[cfg(windows)]
    keep_own_output();
    let mut child = command.spawn().map_err(cannot)?;
    let exit = Arc::new(OnceLock::new());
    let told = exit.clone();
    // Waits for as long as the server lives: on Unix an exited child stays
    // a zombie until someone does.
    std::thread::Builder::new()
        .name("h7-server exit".into())
        .spawn(move || {
            let why = match child.wait() {
                Ok(status) => exited(status),
                Err(e) => format!("it cannot be waited for: {e}"),
            };
            let _ = told.set(why);
        })
        .map_err(cannot)?;
    Ok(Started { exit })
}

fn exited(status: ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("it exited with code {code}"),
        None => format!("it was stopped ({status})"),
    }
}

/// The last line of the server's log, without its time, if it was written
/// since `since`.
pub(crate) fn last_log_line(log: &Path, since: SystemTime) -> Option<String> {
    let mut file = fs::File::open(log).ok()?;
    let meta = file.metadata().ok()?;
    // An older line is an earlier server's: this one exited before it wrote.
    if meta.modified().ok()? + Duration::from_secs(1) < since {
        return None;
    }
    file.seek(SeekFrom::Start(meta.len().saturating_sub(LOG_TAIL)))
        .ok()?;
    let mut tail = Vec::new();
    file.take(LOG_TAIL).read_to_end(&mut tail).ok()?;
    let tail = String::from_utf8_lossy(&tail);
    let last = tail.trim_end().lines().last()?.trim();
    let line = match last.split_once(' ') {
        Some((time, rest)) if time.bytes().all(|b| b.is_ascii_digit()) => rest,
        _ => last,
    };
    (!line.is_empty()).then(|| line.to_string())
}

/// True when the error says nothing listens at the address: no server runs.
fn nothing_listens(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

/// A connect error, said plainly: a pipe the app may not open belongs to a
/// server started as administrator (or by another user).
pub(crate) fn connect_error(error: &io::Error, endpoint: &Path) -> OpenError {
    let at = endpoint.display();
    if error.kind() == io::ErrorKind::PermissionDenied {
        return OpenError::new(
            Kind::Denied,
            format!(
                "cannot open {at}: an h7-server started as administrator, or by another user, \
                 holds it; stop it with `h7 stop` from an elevated terminal (or as that user), \
                 then open H7 again"
            ),
        );
    }
    if nothing_listens(error) {
        return OpenError::new(
            Kind::NothingListens,
            format!("no h7-server runs at {at}: {error}"),
        );
    }
    OpenError::failed(format!("could not reach h7-server at {at}: {error}"))
}

/// Opens the pipe, once. On Windows every instance of it can be taken for
/// a moment, which is not a failure.
async fn open(endpoint: &Path) -> io::Result<Client> {
    const ERROR_PIPE_BUSY: i32 = 231;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match Client::connect(endpoint).await {
            Err(e)
                if cfg!(windows)
                    && e.raw_os_error() == Some(ERROR_PIPE_BUSY)
                    && Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            done => return done,
        }
    }
}

/// Connects to a server already running, never starting one.
pub async fn connect(address: &Address) -> Result<Client, OpenError> {
    open(&address.endpoint)
        .await
        .map_err(|e| connect_error(&e, &address.endpoint))
}

/// Connects, starting the server with what `server` gives when nothing
/// listens, and waiting up to `limit` for it.
pub async fn connect_or_start(
    address: &Address,
    server: impl FnOnce() -> Result<Command, OpenError>,
    limit: Duration,
) -> Result<Client, OpenError> {
    match connect(address).await {
        Err(e) if e.kind == Kind::NothingListens => {}
        done => return done,
    }
    let since = SystemTime::now();
    let started = start(server()?)?;
    let deadline = Instant::now() + limit;
    let at = address.endpoint.display();
    loop {
        tokio::time::sleep(RETRY).await;
        // Read before connecting: a server that exits after another took
        // its place still finds that one.
        let exited = started.exit.get();
        let error = match connect(address).await {
            Err(e) if e.kind == Kind::NothingListens => e,
            done => return done,
        };
        if let Some(why) = exited {
            // Why it exited is in its log: a config.toml that does not
            // parse, a lock another holds.
            let log = address.log();
            let said = last_log_line(&log, since)
                .map(|line| format!(": {line}"))
                .unwrap_or_default();
            return Err(OpenError::failed(format!(
                "h7-server stopped before it listened at {at}: {why}{said} (see {})",
                log.display()
            )));
        }
        if Instant::now() >= deadline {
            return Err(OpenError::failed(format!(
                "h7-server was started but did not listen within {} s: {}",
                limit.as_secs(),
                error.message
            )));
        }
    }
}

/// Connects; when nothing listens, starts the installed server, which gets
/// the user's PATH and variables (`search_path`). With the client comes what a server
/// started here will not find; none if it ran already.
pub async fn connect_or_launch(
    address: &Address,
) -> Result<(Client, Option<Vec<&'static str>>), OpenError> {
    let found = search_path::find(&address.home);
    launch(address, || server_path(&address.home), found).await
}

async fn launch(
    address: &Address,
    server: impl FnOnce() -> Result<PathBuf, OpenError>,
    found: impl Future<Output = Found>,
) -> Result<(Client, Option<Vec<&'static str>>), OpenError> {
    // First of all: a server that runs needs no PATH worked out.
    match connect(address).await {
        Err(e) if e.kind == Kind::NothingListens => {}
        done => return done.map(|client| (client, None)),
    }
    let path = server()?;
    let Found {
        vars,
        path: on,
        lacks,
    } = found.await;
    let mut started = false;
    let server = || {
        started = true;
        let mut command = command(&path, &address.home);
        command.envs(vars);
        if let Some(on) = on {
            command.env("PATH", on);
        }
        if std::env::current_exe().is_ok_and(|exe| in_app(&exe)) {
            command.env(NOTIFY_APP, APP_ID);
        }
        Ok(command)
    };
    // Another window may have started one meanwhile: that one is taken.
    let client = connect_or_start(address, server, START_TIMEOUT).await?;
    Ok((client, started.then_some(lacks)))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn exe() -> String {
        format!("h7-server{}", std::env::consts::EXE_SUFFIX)
    }

    fn put(dir: &Path) -> PathBuf {
        fs::create_dir_all(dir).unwrap();
        let path = dir.join(exe());
        fs::write(&path, "").unwrap();
        path
    }

    #[test]
    fn the_server_is_h7_server_then_the_installed_one_then_the_one_beside() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("h7");
        let beside = temp.path().join("app");
        assert!(find_server(None, &home, Some(&beside)).is_err());

        let next = put(&beside);
        assert_eq!(find_server(None, &home, Some(&beside)).unwrap(), next);

        let installed = put(&home.join("versions").join("0.5.0-abc1234"));
        fs::write(home.join("current"), "0.5.0-abc1234\n").unwrap();
        assert_eq!(find_server(None, &home, Some(&beside)).unwrap(), installed);

        let set = put(&temp.path().join("mine"));
        let found = find_server(Some(set.clone()), &home, Some(&beside));
        assert_eq!(found.unwrap(), set);
        let bare = find_server(Some("h7-server".into()), &home, None);
        assert_eq!(bare.unwrap(), PathBuf::from("h7-server"));
        let relative = PathBuf::from("src/lib.rs");
        let found = find_server(Some(relative.clone()), &home, None).unwrap();
        assert!(found.is_absolute() && found.ends_with(relative));
        let gone = find_server(Some(temp.path().join("no/server")), &home, None);
        assert!(gone.unwrap_err().message.contains("H7_SERVER"));
    }

    #[test]
    fn notifications_are_the_app_s_only_when_it_is_one() {
        for (exe, app) in [
            ("/Applications/H7.app/Contents/MacOS/h7-desktop", true),
            ("/Users/a/h7/target/debug/h7-desktop", false),
            ("/Users/a/Contents/MacOS/h7-desktop", false),
            ("/usr/bin/h7-desktop", false),
        ] {
            assert_eq!(in_app(Path::new(exe)), app, "{exe}");
        }
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert_eq!(config["identifier"], APP_ID);
    }

    // `current` can name a version an update has since removed.
    #[test]
    fn a_current_that_names_no_build_falls_back_to_the_one_beside() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("current"), "gone").unwrap();
        let beside = put(&temp.path().join("app"));
        let found = find_server(None, temp.path(), beside.parent());
        assert_eq!(found.unwrap(), beside);
    }

    #[test]
    fn the_last_log_line_is_this_server_s_and_has_no_time() {
        let temp = tempfile::tempdir().unwrap();
        let log = temp.path().join("server.log");
        let now = SystemTime::now();
        assert_eq!(last_log_line(&log, now), None);
        fs::write(&log, "1700000000 first\n1700000001 config.toml: bad\n").unwrap();
        assert_eq!(last_log_line(&log, now).unwrap(), "config.toml: bad");
        let later = SystemTime::now() + Duration::from_secs(60);
        assert_eq!(last_log_line(&log, later), None);
    }

    #[test]
    fn a_connect_error_says_what_to_do() {
        let at = Path::new("h7.sock");
        let kind = |k: io::ErrorKind| connect_error(&k.into(), at).kind;
        assert_eq!(kind(io::ErrorKind::NotFound), Kind::NothingListens);
        assert_eq!(kind(io::ErrorKind::ConnectionRefused), Kind::NothingListens);
        assert_eq!(kind(io::ErrorKind::PermissionDenied), Kind::Denied);
        assert_eq!(kind(io::ErrorKind::TimedOut), Kind::Failed);
    }

    #[tokio::test]
    async fn nothing_listens_unless_a_server_is_started() {
        let temp = tempfile::tempdir().unwrap();
        let address = Address::of(&temp.path().join("h7")).unwrap();
        let error = connect(&address).await.err().unwrap();
        assert_eq!(error.kind, Kind::NothingListens);
    }

    // It must not have the terminal the app was started from.
    #[cfg(unix)]
    #[test]
    fn the_server_has_a_session_of_its_own() {
        let mut child = command(Path::new("cat"), Path::new("/"))
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = i32::try_from(child.id()).unwrap();
        // SAFETY: getsid only reads.
        let session = unsafe { libc::getsid(pid) };
        drop(child.stdin.take());
        child.wait().unwrap();
        assert_eq!(session, pid);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_server_started_here_gets_the_path_that_was_found() {
        let temp = tempfile::tempdir().unwrap();
        let address = Address::of(&temp.path().join("h7")).unwrap();
        let (script, out) = (temp.path().join("server"), temp.path().join("path"));
        let body = format!("echo \"$PATH $SOME_KEY\" > '{}'", out.display());
        search_path::tests::fake::script(&script, &body);
        let found = async {
            Found {
                path: Some("/found/bin:/bin".into()),
                vars: vec![("SOME_KEY".into(), "a key".into())],
                lacks: Vec::new(),
            }
        };
        let done = launch(&address, || Ok(script), found).await;
        assert!(done.is_err());
        assert_eq!(fs::read_to_string(&out).unwrap(), "/found/bin:/bin a key\n");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_server_that_runs_already_needs_no_path_and_lacks_nothing_known() {
        let temp = tempfile::tempdir().unwrap();
        let address = Address::of(&temp.path().join("h7")).unwrap();
        let _server = tokio::net::UnixListener::bind(&address.endpoint).unwrap();
        let found = async { panic!("the PATH was worked out") };
        let done = launch(&address, || panic!("a server was looked for"), found).await;
        assert_eq!(done.map(|(_, lacks)| lacks).ok(), Some(None));
    }

    // Another window started one while the PATH was worked out: what that
    // server lacks is not known here.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_server_another_window_started_meanwhile_lacks_nothing_known() {
        let temp = tempfile::tempdir().unwrap();
        let address = Address::of(&temp.path().join("h7")).unwrap();
        let mut other = None;
        let found = async {
            other = tokio::net::UnixListener::bind(&address.endpoint).ok();
            Found {
                path: None,
                vars: Vec::new(),
                lacks: vec!["claude"],
            }
        };
        let server = || Ok(temp.path().join("not started"));
        let done = launch(&address, server, found).await;
        assert_eq!(done.map(|(_, lacks)| lacks).ok(), Some(None));
        assert!(other.is_some());
    }

    #[tokio::test]
    async fn without_a_server_to_start_no_shell_is_asked() {
        let temp = tempfile::tempdir().unwrap();
        let address = Address::of(&temp.path().join("h7")).unwrap();
        let found = async { panic!("the PATH was worked out") };
        let none = || Err(OpenError::failed("not found"));
        let error = launch(&address, none, found).await.err().unwrap();
        assert_eq!(error.message, "not found");
    }

    /// A program that exits at once with code 3.
    fn quitter() -> Command {
        if cfg!(windows) {
            let mut command = Command::new("cmd");
            command.args(["/c", "exit 3"]);
            command
        } else {
            let mut command = Command::new("sh");
            command.args(["-c", "exit 3"]);
            command
        }
    }

    #[tokio::test]
    async fn a_server_that_exits_ends_the_wait_and_its_last_line_says_why() {
        let temp = tempfile::tempdir().unwrap();
        let address = Address::of(&temp.path().join("h7")).unwrap();
        let log = address.log();
        let server = || {
            fs::write(&log, "1700000000 config.toml does not parse\n").unwrap();
            Ok(quitter())
        };
        let begun = Instant::now();
        let error = connect_or_start(&address, server, START_TIMEOUT)
            .await
            .err()
            .unwrap();
        assert!(begun.elapsed() < START_TIMEOUT);
        assert_eq!(error.kind, Kind::Failed);
        assert!(
            error
                .message
                .contains("it exited with code 3: config.toml does not parse"),
            "{error}"
        );
    }
}
