//! Reaching the H7 0.6 server: its pipe, or, when nothing listens, the
//! server started (`serve --home <home>`) and waited for, as `start.rs`
//! does for 0.5.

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

/// The 0.6 server's name while `h7-server` is the 0.5 one. The cutover
/// renames it to `h7-server`; this app then finds 0.6 by that name (and by
/// `H7_SERVER`), and no longer falls back to the 0.5 link.
pub const SERVER_NAMES: [&str; 1] = ["h7-server-06"];

/// Names the 0.6 server while `H7_SERVER` names the 0.5 one.
pub const SERVER_VAR: &str = "H7_SERVER_06";

/// The server to start: [`SERVER_VAR`], else the installed H7's, else one
/// beside this executable (`start::server_path`'s order), by
/// [`SERVER_NAMES`].
pub fn server_path(home: &Path) -> Result<PathBuf, OpenError> {
    let set = std::env::var_os(SERVER_VAR).filter(|v| !v.is_empty());
    let exe = std::env::current_exe().ok();
    start::find_server_named(
        set.map(PathBuf::from),
        home,
        exe.as_deref().and_then(Path::parent),
        &SERVER_NAMES,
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
    match connect(home).await {
        Err(e) if e.kind == Kind::NothingListens => {}
        done => return done.map(|pipe| (pipe, None)),
    }
    let Found { vars, path, lacks } = search_path::find(&home.path).await;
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
    #![allow(clippy::unwrap_used)]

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

    #[test]
    fn only_the_0_6_server_is_found() {
        let temp = tempfile::tempdir().unwrap();
        let beside = temp.path().join("app");
        std::fs::create_dir_all(&beside).unwrap();
        let exe = |name: &str| beside.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        // The 0.5 server, which the 0.5 link starts.
        std::fs::write(exe("h7-server"), "").unwrap();
        let found = start::find_server_named(None, temp.path(), Some(&beside), &SERVER_NAMES);
        assert!(found.is_err());
        std::fs::write(exe("h7-server-06"), "").unwrap();
        let found = start::find_server_named(None, temp.path(), Some(&beside), &SERVER_NAMES);
        assert_eq!(found.unwrap(), exe("h7-server-06"));
    }
}
