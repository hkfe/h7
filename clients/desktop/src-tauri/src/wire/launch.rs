//! Reaching h7-server: its pipe, or, when nothing listens, the server
//! started (`serve --home <home>`) and waited for.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use tokio::time::Instant;

use crate::error::{Kind, OpenError};
use crate::search_path::{self, Found};
use crate::start::{self, START_TIMEOUT};
use crate::wire::home::Home;

#[cfg(unix)]
pub type Pipe = tokio::net::UnixStream;
#[cfg(windows)]
pub type Pipe = tokio::net::windows::named_pipe::NamedPipeClient;

const RETRY: Duration = Duration::from_millis(100);

/// Names the server to start, wherever it is.
pub const SERVER_VAR: &str = "H7_SERVER";

/// The server to start: [`SERVER_VAR`], else the installed H7's, else one
/// beside this executable.
pub fn server_path(home: &Path) -> Result<PathBuf, OpenError> {
    let set = std::env::var_os(SERVER_VAR).filter(|v| !v.is_empty());
    let exe = std::env::current_exe().ok();
    start::find_server(
        set.map(PathBuf::from),
        home,
        exe.as_deref().and_then(Path::parent),
    )
}

/// Opens the pipe, once. On Windows every instance of it can be taken for
/// a moment, which is not a failure.
pub async fn open(endpoint: &Path) -> io::Result<Pipe> {
    #[cfg(unix)]
    {
        tokio::net::UnixStream::connect(endpoint).await
    }
    #[cfg(windows)]
    {
        const ERROR_PIPE_BUSY: i32 = 231;
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match tokio::net::windows::named_pipe::ClientOptions::new().open(endpoint) {
                Err(e)
                    if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && Instant::now() < deadline =>
                {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                done => return done,
            }
        }
    }
}

/// Connects to a server already running, never starting one.
pub async fn connect(home: &Home) -> Result<Pipe, OpenError> {
    let endpoint = home.endpoint();
    open(&endpoint)
        .await
        .map_err(|e| start::connect_error(&e, &endpoint))
}

/// Connects; when nothing listens, starts the server with the user's PATH
/// and variables (`search_path`) and waits for it. With the pipe comes what
/// a server started here will not find; none if it ran already.
pub async fn connect_or_launch(
    home: &Home,
    server: &Path,
) -> Result<(Pipe, Option<Vec<&'static str>>), OpenError> {
    launch(home, server, search_path::find(&home.path)).await
}

async fn launch(
    home: &Home,
    server: &Path,
    found: impl Future<Output = Found>,
) -> Result<(Pipe, Option<Vec<&'static str>>), OpenError> {
    // First of all: a server that runs needs no PATH worked out.
    match connect(home).await {
        Err(e) if e.kind == Kind::NothingListens => {}
        done => return done.map(|pipe| (pipe, None)),
    }
    let Found { vars, path, lacks } = found.await;
    let mut command = start::command(server, &home.path);
    command.arg("serve").arg("--home").arg(&home.path);
    command.envs(vars);
    if let Some(path) = path {
        command.env("PATH", path);
    }
    // Another window may have started one meanwhile: that one is taken.
    match connect(home).await {
        Err(e) if e.kind == Kind::NothingListens => {}
        done => return done.map(|pipe| (pipe, None)),
    }
    let since = SystemTime::now();
    let started = start::start(command)?;
    let deadline = Instant::now() + START_TIMEOUT;
    let at = home.endpoint();
    let at = at.display();
    loop {
        tokio::time::sleep(RETRY).await;
        // Read before connecting: a server that exits after another took
        // its place still finds that one.
        let exited = started.exited();
        let error = match connect(home).await {
            Err(e) if e.kind == Kind::NothingListens => e,
            done => return done.map(|pipe| (pipe, Some(lacks))),
        };
        if let Some(why) = exited {
            let log = home.log();
            let said = start::last_log_line(&log, since)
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
                START_TIMEOUT.as_secs(),
                error.message
            )));
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[tokio::test]
    async fn nothing_listens_unless_a_server_is_started() {
        let temp = tempfile::tempdir().unwrap();
        let home = Home {
            path: temp.path().join("h7"),
        };
        let error = connect(&home).await.err().unwrap();
        assert_eq!(error.kind, Kind::NothingListens);
    }

    #[cfg(unix)]
    fn home(temp: &Path) -> Home {
        let home = Home {
            path: temp.join("h7"),
        };
        std::fs::create_dir_all(home.endpoint().parent().unwrap()).unwrap();
        std::fs::create_dir_all(home.log().parent().unwrap()).unwrap();
        home
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_server_started_here_gets_its_home_and_the_path_that_was_found() {
        let temp = tempfile::tempdir().unwrap();
        let home = home(temp.path());
        let (script, out) = (temp.path().join("server"), temp.path().join("got"));
        let body = format!("echo \"$* $PATH $SOME_KEY\" > '{}'", out.display());
        search_path::tests::fake::script(&script, &body);
        let found = async {
            Found {
                path: Some("/found/bin:/bin".into()),
                vars: vec![("SOME_KEY".into(), "a key".into())],
                lacks: Vec::new(),
            }
        };
        assert!(launch(&home, &script, found).await.is_err());
        assert_eq!(
            std::fs::read_to_string(&out).unwrap(),
            format!(
                "serve --home {} /found/bin:/bin a key\n",
                home.path.display()
            )
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_server_that_runs_already_needs_no_path_and_lacks_nothing_known() {
        let temp = tempfile::tempdir().unwrap();
        let home = home(temp.path());
        let _server = tokio::net::UnixListener::bind(home.endpoint()).unwrap();
        let found = async { panic!("the PATH was worked out") };
        let done = launch(&home, Path::new("not started"), found).await;
        assert_eq!(done.map(|(_, lacks)| lacks).ok(), Some(None));
    }

    // Another window started one while the PATH was worked out: what that
    // server lacks is not known here.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_server_another_window_started_meanwhile_lacks_nothing_known() {
        let temp = tempfile::tempdir().unwrap();
        let home = home(temp.path());
        let mut other = None;
        let found = async {
            other = tokio::net::UnixListener::bind(home.endpoint()).ok();
            Found {
                path: None,
                vars: Vec::new(),
                lacks: vec!["claude"],
            }
        };
        let done = launch(&home, Path::new("not started"), found).await;
        assert_eq!(done.map(|(_, lacks)| lacks).ok(), Some(None));
        assert!(other.is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_server_that_exits_ends_the_wait_and_its_last_line_says_why() {
        let temp = tempfile::tempdir().unwrap();
        let home = home(temp.path());
        let script = temp.path().join("server");
        let line = "2026-12-30T03:44:18.03Z ERROR config.toml does not parse";
        let body = format!("echo '{line}' > '{}'\nexit 3", home.log().display());
        search_path::tests::fake::script(&script, &body);
        let found = async {
            Found {
                path: None,
                vars: Vec::new(),
                lacks: Vec::new(),
            }
        };
        let begun = Instant::now();
        let error = launch(&home, &script, found).await.err().unwrap();
        assert!(begun.elapsed() < START_TIMEOUT);
        assert_eq!(error.kind, Kind::Failed);
        assert!(
            (error.message).contains("it exited with code 3: ERROR config.toml does not parse"),
            "{error}"
        );
    }
}
