#![allow(clippy::unwrap_used, clippy::expect_used)]
//! End-to-end tests: run the real `h7` binary, with the server as a detached
//! process, each test under its own `H7_HOME`.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

/// The built binary with `H7_HOME` and the fake backend set through the child's
/// environment only, so tests can run in parallel.
fn h7(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_h7"));
    command
        .env("H7_HOME", home)
        .env("H7_ENABLE_FAKE_BACKEND", "1")
        .env_remove("H7_SERVER_EXE")
        .stdin(Stdio::null());
    command
}

/// Stops the test's server when dropped, on every exit path including panics.
struct ServerGuard<'a> {
    home: &'a Path,
}

impl<'a> ServerGuard<'a> {
    fn new(home: &'a Path) -> Self {
        Self { home }
    }
}

impl Drop for ServerGuard<'_> {
    fn drop(&mut self) {
        // Best effort: a failure here must not mask the test's own result.
        let _ = h7(self.home).args(["server", "stop"]).output();
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn describe(output: &Output) -> String {
    format!(
        "status {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        stdout(output),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// Parses N out of "server running (pid N)".
fn started_pid(output: &Output) -> u32 {
    let text = stdout(output);
    text.trim()
        .strip_prefix("server running (pid ")
        .and_then(|rest| rest.strip_suffix(')'))
        .and_then(|pid| pid.parse().ok())
        .unwrap_or_else(|| panic!("unexpected start output: {}", describe(output)))
}

#[test]
fn server_start_status_stop() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    let status = h7(home.path()).args(["server", "status"]).output().unwrap();
    assert_eq!(status.status.code(), Some(1), "{}", describe(&status));
    assert!(
        stdout(&status).contains("not running"),
        "{}",
        describe(&status)
    );

    let start = h7(home.path()).args(["server", "start"]).output().unwrap();
    assert!(start.status.success(), "{}", describe(&start));

    let status = h7(home.path()).args(["server", "status"]).output().unwrap();
    assert!(status.status.success(), "{}", describe(&status));
    assert!(stdout(&status).contains("pid"), "{}", describe(&status));

    let stop = h7(home.path()).args(["server", "stop"]).output().unwrap();
    assert!(stop.status.success(), "{}", describe(&stop));

    let status = h7(home.path()).args(["server", "status"]).output().unwrap();
    assert_eq!(status.status.code(), Some(1), "{}", describe(&status));
}

#[test]
fn autostart_race() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    let children: Vec<_> = (0..5)
        .map(|_| {
            h7(home.path())
                .args(["server", "start"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let outputs: Vec<Output> = children
        .into_iter()
        .map(|c| c.wait_with_output().unwrap())
        .collect();

    for output in &outputs {
        assert!(output.status.success(), "{}", describe(output));
    }
    let pids: Vec<u32> = outputs.iter().map(started_pid).collect();
    assert!(
        pids.iter().all(|p| *p == pids[0]),
        "clients saw different servers: {pids:?}"
    );
}

/// Waits for `child` to exit, up to `limit`.
fn exited_within(child: &mut Child, limit: Duration) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return Some(status);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Two servers started by hand at the same moment: one binds, the other
/// finds it running. Neither takes the other's socket for a stale one.
#[test]
fn two_manual_starts_leave_exactly_one_server() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    let mut servers: Vec<Child> = (0..2)
        .map(|_| {
            h7(home.path())
                .args(["server", "run"])
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();

    // One of them gives up, and soon.
    let deadline = Instant::now() + Duration::from_secs(20);
    let loser = loop {
        let exited = servers
            .iter_mut()
            .position(|server| server.try_wait().unwrap().is_some());
        if let Some(index) = exited {
            break servers.remove(index);
        }
        if Instant::now() >= deadline {
            for server in &mut servers {
                let _ = server.kill();
            }
            panic!("both servers are still running");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut winner = servers.remove(0);
    let lost = loser.wait_with_output().unwrap();
    assert_eq!(lost.status.code(), Some(1), "{}", describe(&lost));
    assert!(
        stderr(&lost).contains("already running"),
        "{}",
        describe(&lost)
    );

    // The other one stays up and is the server of this home.
    let status = h7(home.path()).args(["server", "status"]).output().unwrap();
    assert!(status.status.success(), "{}", describe(&status));
    assert!(
        stdout(&status).contains(&format!("pid: {}", winner.id())),
        "{}",
        describe(&status)
    );
    assert!(
        winner.try_wait().unwrap().is_none(),
        "the surviving server exited"
    );

    let stop = h7(home.path()).args(["server", "stop"]).output().unwrap();
    assert!(stop.status.success(), "{}", describe(&stop));
    if exited_within(&mut winner, Duration::from_secs(10)).is_none() {
        let _ = winner.kill();
        panic!("the server was still running 10 s after `server stop`");
    }
}

/// Waits until the server log of `home` has a whole line containing `needle`,
/// up to `limit`.
fn wait_for_log_line(home: &Path, needle: &str, limit: Duration) {
    let log = home.join("logs").join("server.log");
    let deadline = Instant::now() + limit;
    loop {
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        // Only lines ended by a newline: the last one may still be being written.
        let whole = text.rfind('\n').map_or("", |end| &text[..end]);
        if whole.lines().any(|line| line.contains(needle)) {
            return;
        }
        if Instant::now() >= deadline {
            panic!(
                "`{needle}` did not reach {} within {limit:?}: {text}",
                log.display()
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// `h7 server logs` prints the server's log, without needing a server.
#[test]
fn server_logs_prints_the_log() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    // No server has ever run for this home: there is no log.
    let none = h7(home.path()).args(["server", "logs"]).output().unwrap();
    assert_eq!(none.status.code(), Some(1), "{}", describe(&none));
    assert!(
        stderr(&none).contains("no server log"),
        "{}",
        describe(&none)
    );

    let start = h7(home.path()).args(["server", "start"]).output().unwrap();
    assert!(start.status.success(), "{}", describe(&start));
    let pid = started_pid(&start);
    let stop = h7(home.path()).args(["server", "stop"]).output().unwrap();
    assert!(stop.status.success(), "{}", describe(&stop));
    // `server stop` returns once the server has answered, which can be before
    // the server has written its last line.
    wait_for_log_line(home.path(), "server stopped", Duration::from_secs(10));

    let logs = h7(home.path()).args(["server", "logs"]).output().unwrap();
    assert!(logs.status.success(), "{}", describe(&logs));
    let text = stdout(&logs);
    assert_eq!(
        text,
        std::fs::read_to_string(home.path().join("logs").join("server.log")).unwrap(),
        "a short log is printed whole"
    );
    let started = text
        .lines()
        .position(|line| line.contains("server started") && line.contains(&format!("pid={pid}")))
        .unwrap_or_else(|| panic!("no start line: {text}"));
    let stopped = text
        .lines()
        .position(|line| line.contains("server stopped"))
        .unwrap_or_else(|| panic!("no stop line: {text}"));
    assert!(started < stopped, "{text}");
}

/// `h7 server logs -f` prints the log so far and then what the server logs
/// from then on, until it is stopped.
#[test]
fn server_logs_follows_the_log() {
    use std::io::{BufRead, BufReader};
    use std::sync::mpsc;

    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());
    let start = h7(home.path()).args(["server", "start"]).output().unwrap();
    assert!(start.status.success(), "{}", describe(&start));

    let mut follower = ChildGuard(
        h7(home.path())
            .args(["server", "logs", "-f"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let follower_stdout = follower.0.stdout.take().unwrap();
    let (lines, printed) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(follower_stdout).lines() {
            let Ok(line) = line else { break };
            if lines.send(line).is_err() {
                break;
            }
        }
    });
    // Waits for a printed line that contains `needle`.
    let wait_for = |needle: &str| {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut seen = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match printed.recv_timeout(left) {
                Ok(line) if line.contains(needle) => return,
                Ok(line) => seen.push(line),
                Err(_) => panic!("`{needle}` was not printed; printed: {seen:#?}"),
            }
        }
    };

    // What was logged before it started.
    wait_for("server started");
    // And what is logged afterwards, while it is still running.
    let stop = h7(home.path()).args(["server", "stop"]).output().unwrap();
    assert!(stop.status.success(), "{}", describe(&stop));
    wait_for("server stopped");
    assert!(
        follower.0.try_wait().unwrap().is_none(),
        "`logs -f` exited by itself"
    );
}

#[test]
fn server_outlives_client() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    let start = h7(home.path()).args(["server", "start"]).output().unwrap();
    assert!(start.status.success(), "{}", describe(&start));
    let pid = started_pid(&start);

    std::thread::sleep(Duration::from_secs(1));

    let status = h7(home.path()).args(["server", "status"]).output().unwrap();
    assert!(status.status.success(), "{}", describe(&status));
    assert!(
        stdout(&status).contains(&format!("pid: {pid}")),
        "{}",
        describe(&status)
    );
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Runs `h7 run --backend fake <prompt>` and returns its output and the session id.
fn run_fake(home: &Path, prompt: &str) -> (Output, String) {
    let output = h7(home)
        .args(["run", "--backend", "fake", prompt])
        .output()
        .unwrap();
    let id = stderr(&output)
        .lines()
        .find_map(|line| line.strip_prefix("session "))
        .unwrap_or_else(|| panic!("no session line: {}", describe(&output)))
        .trim()
        .to_string();
    (output, id)
}

/// Kills the child when dropped, so a failing test leaves no process behind.
struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn run_prints_echo() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    let (output, id) = run_fake(home.path(), "hello");
    assert_eq!(output.status.code(), Some(0), "{}", describe(&output));
    assert_eq!(stdout(&output), "> hello\necho: hello\n");
    assert!(
        stderr(&output).contains("session "),
        "{}",
        describe(&output)
    );
    assert!(!id.is_empty());
}

#[test]
fn run_autostarts_server() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    let status = h7(home.path()).args(["server", "status"]).output().unwrap();
    assert_eq!(status.status.code(), Some(1), "server must start stopped");

    let (output, _) = run_fake(home.path(), "hello");
    assert!(output.status.success(), "{}", describe(&output));

    let status = h7(home.path()).args(["server", "status"]).output().unwrap();
    assert!(status.status.success(), "{}", describe(&status));
}

/// After `h7 server stop` suspends the session, `ls` and `send` start a server
/// again and the session resumes on its next message.
#[test]
fn send_to_a_suspended_session_autostarts_the_server() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    let (run, id) = run_fake(home.path(), "hello");
    assert!(run.status.success(), "{}", describe(&run));
    let stop = h7(home.path()).args(["server", "stop"]).output().unwrap();
    assert!(stop.status.success(), "{}", describe(&stop));
    let status = h7(home.path()).args(["server", "status"]).output().unwrap();
    assert_eq!(status.status.code(), Some(1), "{}", describe(&status));

    let ls = h7(home.path()).args(["ls", "--all"]).output().unwrap();
    assert!(ls.status.success(), "{}", describe(&ls));
    assert!(stdout(&ls).contains(&id), "{}", describe(&ls));

    let send = h7(home.path())
        .args(["send", &id, "again"])
        .output()
        .unwrap();
    assert!(send.status.success(), "{}", describe(&send));
    assert!(stdout(&send).contains("echo: again"), "{}", describe(&send));
}

#[test]
fn attach_replays() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    let (run, id) = run_fake(home.path(), "hello");
    let attach = h7(home.path())
        .args(["attach", "--no-follow", &id])
        .output()
        .unwrap();
    assert!(attach.status.success(), "{}", describe(&attach));
    assert_eq!(stdout(&attach), stdout(&run), "{}", describe(&attach));

    // Without an id it picks the most recent session.
    let latest = h7(home.path())
        .args(["attach", "--no-follow"])
        .output()
        .unwrap();
    assert_eq!(stdout(&latest), stdout(&run), "{}", describe(&latest));
}

#[test]
fn attach_follows_live() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    let (_, id) = run_fake(home.path(), "hello");
    let mut attach = ChildGuard(
        h7(home.path())
            .args(["attach", &id])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );

    let send = h7(home.path())
        .args(["send", &id, "again"])
        .output()
        .unwrap();
    assert!(send.status.success(), "{}", describe(&send));
    assert_eq!(
        stdout(&send),
        "> again\necho: again\n",
        "{}",
        describe(&send)
    );
    let close = h7(home.path()).args(["close", &id]).output().unwrap();
    assert!(close.status.success(), "{}", describe(&close));

    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = attach.0.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "attach did not exit after close");
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut out = String::new();
    attach
        .0
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut out)
        .unwrap();
    assert!(status.success(), "attach exited with {status}: {out}");
    assert!(out.contains("echo: again"), "{out}");
    assert!(out.contains("[exited 0]"), "{out}");
}

#[test]
fn ls_lists() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    let (_, id) = run_fake(home.path(), "hello");
    let ls = h7(home.path()).arg("ls").output().unwrap();
    assert!(ls.status.success(), "{}", describe(&ls));
    let text = stdout(&ls);
    assert!(text.contains(&id), "{}", describe(&ls));
    assert!(text.contains("fake"), "{}", describe(&ls));
    assert!(text.contains("idle"), "{}", describe(&ls));
}

#[test]
fn run_error_exit_code() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    let (output, _) = run_fake(home.path(), "crash");
    assert_eq!(output.status.code(), Some(1), "{}", describe(&output));
    assert!(
        stderr(&output).contains("[error] crashed"),
        "{}",
        describe(&output)
    );
}

#[test]
fn stale_lock_and_socket() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    // Leftovers of a server that died without cleaning up.
    std::fs::write(home.path().join("server.lock"), b"stale").unwrap();
    // On Windows the socket is a named pipe, not a file, so there is nothing to leave behind.
    #[cfg(unix)]
    std::fs::write(home.path().join("h7.sock"), b"stale").unwrap();

    let start = h7(home.path()).args(["server", "start"]).output().unwrap();
    assert!(start.status.success(), "{}", describe(&start));
    let status = h7(home.path()).args(["server", "status"]).output().unwrap();
    assert!(status.status.success(), "{}", describe(&status));
}

#[test]
fn client_survives_server_death_message() {
    use std::io::{BufRead, BufReader};

    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    let (_, id) = run_fake(home.path(), "hello");
    let mut attach = ChildGuard(
        h7(home.path())
            .args(["attach", &id])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    // The replay on stdout proves attach is subscribed and now following.
    let attach_stdout = attach.0.stdout.take().unwrap();
    let (lines_tx, lines) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(attach_stdout).lines() {
            let Ok(line) = line else { break };
            if lines_tx.send(line).is_err() {
                break;
            }
        }
    });
    loop {
        let line = lines
            .recv_timeout(Duration::from_secs(10))
            .expect("attach never printed the replay");
        if line == "echo: hello" {
            break;
        }
    }

    let stop = h7(home.path()).args(["server", "stop"]).output().unwrap();
    assert!(stop.status.success(), "{}", describe(&stop));

    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = attach.0.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "attach did not exit after the server stopped"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut err = String::new();
    attach
        .0
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut err)
        .unwrap();
    assert_eq!(status.code(), Some(1), "stderr: {err}");
    assert!(err.contains("server connection closed"), "stderr: {err}");
}

/// The auto-started server must not keep the working directory of the client
/// that started it: on Windows a directory in use as a process's cwd cannot
/// be deleted.
#[test]
fn autostarted_server_does_not_hold_the_client_cwd() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());
    let cwd = tempfile::tempdir().unwrap();

    let start = h7(home.path())
        .args(["server", "start"])
        .current_dir(cwd.path())
        .output()
        .unwrap();
    assert!(start.status.success(), "{}", describe(&start));

    cwd.close()
        .expect("the client's cwd cannot be removed while the server runs");
    let status = h7(home.path()).args(["server", "status"]).output().unwrap();
    assert!(status.status.success(), "{}", describe(&status));
}

/// A relative `H7_HOME` names one directory for the client and the server it
/// starts, although the server runs in another working directory.
#[test]
fn a_relative_home_is_the_same_for_the_autostarted_server() {
    /// `h7` as a user would run it: from `cwd`, with `H7_HOME=home`.
    fn h7_in(cwd: &Path) -> Command {
        let mut command = h7(Path::new("home"));
        command.current_dir(cwd);
        command
    }
    struct Stop<'a>(&'a Path);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            let _ = h7_in(self.0).args(["server", "stop"]).output();
        }
    }

    let cwd = tempfile::tempdir().unwrap();
    let _stop = Stop(cwd.path());

    let start = h7_in(cwd.path())
        .args(["server", "start"])
        .output()
        .unwrap();
    assert!(start.status.success(), "{}", describe(&start));
    let status = h7_in(cwd.path())
        .args(["server", "status"])
        .output()
        .unwrap();
    assert!(status.status.success(), "{}", describe(&status));

    let home = cwd.path().join("home");
    assert!(
        home.join("server.lock").exists(),
        "no lock file in the home"
    );
    assert!(
        home.join("logs").join("server.log").exists(),
        "the server did not log into the client's home"
    );
    assert!(
        !home.join("home").exists(),
        "the server resolved the home against its own working directory"
    );
}

/// Starts `h7 run --backend fake slow` and returns it with its session id,
/// read from the `session <id>` line it prints once the session exists. The
/// fake's `slow` turn then runs for another 500 ms.
fn start_slow_run(home: &Path) -> (ChildGuard, String) {
    use std::io::{BufRead, BufReader};

    let mut run = ChildGuard(
        h7(home)
            .args(["run", "--backend", "fake", "slow"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut run_stderr = BufReader::new(run.0.stderr.take().unwrap());
    let mut line = String::new();
    run_stderr.read_line(&mut line).unwrap();
    let id = line
        .trim()
        .strip_prefix("session ")
        .unwrap_or_else(|| panic!("no session line: {line:?}"))
        .to_string();
    (run, id)
}

/// `h7 send` to a session that is mid-turn is queued by the server; it prints
/// only its own turn, not the one running when it was sent.
#[test]
fn send_during_a_turn_prints_only_its_own_turn() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    let (mut run, id) = start_slow_run(home.path());
    let send = h7(home.path())
        .args(["send", &id, "again"])
        .output()
        .unwrap();
    assert!(send.status.success(), "{}", describe(&send));
    assert_eq!(
        stdout(&send),
        "> again\necho: again\n",
        "{}",
        describe(&send)
    );

    // The slow turn is unaffected.
    let status = exited_within(&mut run.0, Duration::from_secs(20)).expect("run did not exit");
    assert!(status.success(), "run exited with {status}");
    let mut out = String::new();
    run.0
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut out)
        .unwrap();
    assert_eq!(out, "> slow\necho: slow\n");
}

/// Two `h7 send` with the same text at the same moment: each follows its own
/// turn. One stopping at the other's turn would exit while its own was still
/// running, leaving the session busy after both have exited.
#[test]
fn concurrent_sends_with_identical_text_each_get_their_own_answer() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    let (run, id) = run_fake(home.path(), "hello");
    assert!(run.status.success(), "{}", describe(&run));
    let senders: Vec<_> = (0..2)
        .map(|_| {
            ChildGuard(
                h7(home.path())
                    .args(["send", &id, "slow"])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap(),
            )
        })
        .collect();
    for mut sender in senders {
        let status =
            exited_within(&mut sender.0, Duration::from_secs(20)).expect("send did not exit");
        let mut out = String::new();
        sender
            .0
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut out)
            .unwrap();
        assert!(status.success(), "send exited with {status}: {out}");
        assert_eq!(out, "> slow\necho: slow\n");
    }
    let ls = h7(home.path()).arg("ls").output().unwrap();
    assert!(ls.status.success(), "{}", describe(&ls));
    let row = stdout(&ls)
        .lines()
        .find(|line| line.contains(&id))
        .map(str::to_string)
        .unwrap_or_else(|| panic!("session missing: {}", describe(&ls)));
    assert!(
        row.contains("idle"),
        "a send exited before its turn ended: {row}"
    );
}

/// SIGTERM stops `h7 server run` by the same path as `server.shutdown`: its
/// sessions are suspended (each log ends with `session_suspended`) and it exits
/// cleanly. Unix only: Windows has no SIGTERM, and a test cannot send Ctrl+C
/// to just one process there.
#[cfg(unix)]
#[test]
fn sigterm_shuts_the_server_down() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());
    let mut server = ChildGuard(
        h7(home.path())
            .args(["server", "run"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while !h7(home.path())
        .args(["server", "status"])
        .output()
        .unwrap()
        .status
        .success()
    {
        assert!(Instant::now() < deadline, "the server never started");
        std::thread::sleep(Duration::from_millis(50));
    }
    let (run, id) = run_fake(home.path(), "hello");
    assert!(run.status.success(), "{}", describe(&run));

    let kill = Command::new("kill")
        .args(["-TERM", &server.0.id().to_string()])
        .status()
        .unwrap();
    assert!(kill.success());
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = server.0.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "the server ignored SIGTERM");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(status.success(), "the server exited with {status}");

    let log = wait_for_log(home.path(), &id, |log| {
        log.lines()
            .last()
            .is_some_and(|line| line.contains("session_suspended"))
    });
    let last: serde_json::Value = serde_json::from_str(log.lines().last().unwrap()).unwrap();
    assert_eq!(last["event"]["type"], "session_suspended", "{log}");
    assert_eq!(last["event"]["reason"], "server_stop", "{log}");
}

#[test]
fn version_flag() {
    let home = tempfile::tempdir().unwrap();
    let output = h7(home.path()).arg("--version").output().unwrap();
    assert!(output.status.success(), "{}", describe(&output));
    // The version comes from `[workspace.package]` in the root Cargo.toml, the
    // single source of truth that the release workflows bump.
    assert_eq!(
        stdout(&output).trim_end(),
        concat!("h7 ", env!("CARGO_PKG_VERSION")),
        "{}",
        describe(&output)
    );
}

#[test]
fn unknown_backend_message() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    let output = h7(home.path())
        .args(["run", "--backend", "nope", "hi"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", describe(&output));
    assert!(stderr(&output).contains("nope"), "{}", describe(&output));
}

/// `h7 run approve` waits on the fake's approval; `h7 approve` from another
/// process answers it, and the run prints the answer and exits 0. Answering
/// again, or answering in an unknown session, fails with exit code 1.
#[test]
fn approve_answers_a_pending_approval() {
    use std::io::{BufRead, BufReader};

    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    let mut run = ChildGuard(
        h7(home.path())
            .args(["run", "--backend", "fake", "approve"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut run_stderr = BufReader::new(run.0.stderr.take().unwrap());
    let mut line = String::new();
    run_stderr.read_line(&mut line).unwrap();
    let id = line
        .trim()
        .strip_prefix("session ")
        .unwrap_or_else(|| panic!("no session line: {line:?}"))
        .to_string();

    // Poll until the approval is pending: until then `h7 approve` fails.
    let deadline = Instant::now() + Duration::from_secs(10);
    let approve = loop {
        let approve = h7(home.path())
            .args(["approve", &id, "a1"])
            .output()
            .unwrap();
        if approve.status.success() || Instant::now() >= deadline {
            break approve;
        }
        assert_eq!(approve.status.code(), Some(1), "{}", describe(&approve));
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(approve.status.success(), "{}", describe(&approve));

    let status = exited_within(&mut run.0, Duration::from_secs(20))
        .expect("run did not exit after the approval");
    let mut out = String::new();
    run.0
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut out)
        .unwrap();
    assert!(status.success(), "run exited with {status}: {out}");
    assert_eq!(
        out,
        "> approve\n[approval a1] shell {\"command\":\"echo hi\"}\n[approved a1]\napproved\n"
    );

    let again = h7(home.path())
        .args(["approve", &id, "a1", "--deny"])
        .output()
        .unwrap();
    assert_eq!(again.status.code(), Some(1), "{}", describe(&again));
    assert!(
        stderr(&again).contains("approval a1 is not pending"),
        "{}",
        describe(&again)
    );

    let unknown = h7(home.path())
        .args(["approve", "nosuchid", "a1"])
        .output()
        .unwrap();
    assert_eq!(unknown.status.code(), Some(1), "{}", describe(&unknown));
    assert!(
        stderr(&unknown).contains("session nosuchid not found"),
        "{}",
        describe(&unknown)
    );
}

/// Bare `h7` opens the interactive UI, which needs a terminal: with its
/// output piped it says so, points at `h7 run` and exits 2 without starting
/// a server.
#[test]
fn bare_h7_without_a_terminal_points_at_run_and_exits_2() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    for flags in [
        &[][..],
        &["--idle-secs", "0", "--no-color", "--session", "abc"],
    ] {
        let output = h7(home.path()).args(flags).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{}", describe(&output));
        assert!(stdout(&output).is_empty(), "{}", describe(&output));
        let hint = stderr(&output);
        assert_eq!(hint.lines().count(), 1, "{}", describe(&output));
        assert!(hint.contains("h7 run"), "{}", describe(&output));
        assert!(hint.contains("terminal"), "{}", describe(&output));
    }

    let status = h7(home.path()).args(["server", "status"]).output().unwrap();
    assert_eq!(status.status.code(), Some(1), "{}", describe(&status));
}

#[test]
fn help_lists_the_flags_of_the_interactive_ui() {
    let home = tempfile::tempdir().unwrap();
    let output = h7(home.path()).arg("--help").output().unwrap();
    assert!(output.status.success(), "{}", describe(&output));
    let help = stdout(&output);
    for flag in ["--idle-secs <N>", "--no-color", "--session <ID>"] {
        assert!(help.contains(flag), "no {flag} in:\n{help}");
    }
    assert!(help.contains("default: 300"), "{help}");
    // The subcommands are still listed.
    for command in ["screensaver", "run", "attach", "send", "ls", "approve"] {
        assert!(help.contains(command), "no {command} in:\n{help}");
    }
}

/// The UI's flags belong to bare `h7`: with a subcommand they are refused
/// rather than silently ignored.
#[test]
fn the_ui_flags_are_refused_with_a_subcommand() {
    let home = tempfile::tempdir().unwrap();
    let output = h7(home.path())
        .args(["--idle-secs", "5", "ls"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{}", describe(&output));
    assert!(
        stderr(&output).contains("--idle-secs"),
        "{}",
        describe(&output)
    );
}

// ---- the Codex backend, against the stand-in `fake_codex` ----------------

/// The `fake_codex` example of `h7-server`, built once per test run. Cargo
/// is asked where it put the binary rather than guessing from this test
/// binary's own path.
fn fake_codex() -> &'static Path {
    use std::sync::OnceLock;

    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let output = Command::new(cargo)
            .args([
                "build",
                "--quiet",
                "-p",
                "h7-server",
                "--example",
                "fake_codex",
                "--message-format=json",
            ])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .stderr(Stdio::inherit())
            .output()
            .unwrap();
        assert!(output.status.success(), "building fake_codex failed");
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|m| m["reason"] == "compiler-artifact" && m["target"]["name"] == "fake_codex")
            .filter_map(|m| m["executable"].as_str().map(PathBuf::from))
            .next_back()
            .expect("cargo reported no executable for fake_codex")
    })
}

/// `h7` with the Codex stand-in as `codex`.
fn h7_codex(home: &Path) -> Command {
    let mut command = h7(home);
    command.env("H7_CODEX_BIN", fake_codex());
    command
}

fn session_id(output: &Output) -> String {
    stderr(output)
        .lines()
        .find_map(|line| line.strip_prefix("session "))
        .unwrap_or_else(|| panic!("no session line: {}", describe(output)))
        .trim()
        .to_string()
}

/// Polls the session's log until `ready` accepts its text, then returns it.
/// The server appends events to the log in the background, so a client can
/// exit (and the server answer it) before the last lines are on disk. Panics
/// with the last text read after 10 s.
fn wait_for_log(home: &Path, id: &str, ready: impl Fn(&str) -> bool) -> String {
    let path = home.join("sessions").join(format!("{id}.jsonl"));
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        // Only lines ended by a newline: the last one may still be being written.
        let log = text.rfind('\n').map_or("", |end| &text[..=end]).to_owned();
        if ready(&log) {
            return log;
        }
        assert!(
            Instant::now() < deadline,
            "the session log never had the expected content: {log}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn run_with_the_codex_backend() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    let run = h7_codex(home.path())
        .args(["run", "--backend", "codex", "hello"])
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(0), "{}", describe(&run));
    assert_eq!(stdout(&run), "> hello\necho: hello\n");
    let id = session_id(&run);

    let ls = h7_codex(home.path()).arg("ls").output().unwrap();
    let line = stdout(&ls)
        .lines()
        .find(|line| line.contains(&id))
        .map(str::to_owned)
        .unwrap_or_else(|| panic!("{}", describe(&ls)));
    assert!(line.contains("codex"), "{line}");

    let send = h7_codex(home.path())
        .args(["send", &id, "again"])
        .output()
        .unwrap();
    assert!(send.status.success(), "{}", describe(&send));
    assert!(stdout(&send).contains("echo: again"), "{}", describe(&send));
}

#[test]
fn codex_tool_calls_carry_their_kind() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    let run = h7_codex(home.path())
        .args(["run", "--backend", "codex", "read"])
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(0), "{}", describe(&run));
    let out = stdout(&run);
    assert!(
        out.contains("[tool] commandExecution"),
        "{}",
        describe(&run)
    );
    assert!(out.contains("h7 fixture"), "{}", describe(&run));
    let log = wait_for_log(home.path(), &session_id(&run), |log| {
        log.lines().any(|line| line.contains("\"tool_call\""))
    });
    let call = log
        .lines()
        .find(|line| line.contains("\"tool_call\""))
        .unwrap_or_else(|| panic!("no tool_call in {log}"));
    assert!(call.contains("\"kind\":\"shell\""), "{call}");

    let warn = h7_codex(home.path())
        .args(["run", "--backend", "codex", "warn"])
        .output()
        .unwrap();
    assert_eq!(warn.status.code(), Some(0), "{}", describe(&warn));
    assert!(
        stderr(&warn).contains("codex: slow network"),
        "{}",
        describe(&warn)
    );
}

#[test]
fn codex_approval_round_trip() {
    use std::io::{BufRead, BufReader};

    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    let mut run = ChildGuard(
        h7_codex(home.path())
            .args(["run", "--backend", "codex", "approve"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut run_stderr = BufReader::new(run.0.stderr.take().unwrap());
    let mut line = String::new();
    run_stderr.read_line(&mut line).unwrap();
    let id = line
        .trim()
        .strip_prefix("session ")
        .unwrap_or_else(|| panic!("no session line: {line:?}"))
        .to_string();

    // Until the approval is pending, `h7 approve` fails.
    let deadline = Instant::now() + Duration::from_secs(20);
    let approve = loop {
        let approve = h7_codex(home.path())
            .args(["approve", &id, "0"])
            .output()
            .unwrap();
        if approve.status.success() || Instant::now() >= deadline {
            break approve;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(approve.status.success(), "{}", describe(&approve));

    let status = exited_within(&mut run.0, Duration::from_secs(20))
        .expect("run did not exit after the approval");
    let mut out = String::new();
    run.0
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut out)
        .unwrap();
    assert!(status.success(), "run exited with {status}: {out}");
    assert!(out.contains("[approval 0]"), "{out}");
    assert!(out.contains("[approved 0]"), "{out}");
    assert!(out.trim_end().ends_with("approved"), "{out}");
}

#[test]
fn codex_permission_mode_is_passed() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    let run = h7_codex(home.path())
        .args([
            "run",
            "--backend",
            "codex",
            "--permission-mode",
            "read-only",
            "hello",
        ])
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(0), "{}", describe(&run));
    let log = wait_for_log(home.path(), &session_id(&run), |log| {
        log.contains("\"approvalPolicy\":\"untrusted\"")
            && log.contains("\"sandbox\":\"read-only\"")
    });
    assert!(log.contains("\"approvalPolicy\":\"untrusted\""), "{log}");
    assert!(log.contains("\"sandbox\":\"read-only\""), "{log}");
}

#[test]
fn an_unknown_codex_permission_mode_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    let run = h7_codex(home.path())
        .args([
            "run",
            "--backend",
            "codex",
            "--permission-mode",
            "dontAsk",
            "hello",
        ])
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(1), "{}", describe(&run));
    assert!(
        stderr(&run).contains("unknown permission mode"),
        "{}",
        describe(&run)
    );
    let ls = h7_codex(home.path()).arg("ls").output().unwrap();
    assert!(stdout(&ls).contains("no sessions"), "{}", describe(&ls));
}

#[test]
fn a_missing_codex_is_reported() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    let missing = home.path().join("no-such-codex");
    let run = h7(home.path())
        .env("H7_CODEX_BIN", &missing)
        .args(["run", "--backend", "codex", "hello"])
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(1), "{}", describe(&run));
    assert!(
        stderr(&run).contains("does not exist"),
        "{}",
        describe(&run)
    );
}

#[test]
fn closing_a_codex_session_ends_the_process() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    let run = h7_codex(home.path())
        .args(["run", "--backend", "codex", "hello"])
        .output()
        .unwrap();
    let id = session_id(&run);
    let close = h7_codex(home.path()).args(["close", &id]).output().unwrap();
    assert!(close.status.success(), "{}", describe(&close));
    let ls = h7_codex(home.path()).arg("ls").output().unwrap();
    let line = stdout(&ls)
        .lines()
        .find(|line| line.contains(&id))
        .map(str::to_owned)
        .unwrap_or_else(|| panic!("{}", describe(&ls)));
    assert!(line.contains("exited"), "{line}");
}

/// Two `h7 send` issued while a turn is pending: the server queues them, each
/// prints only its own turn, and the stand-in (which exits 70 on a
/// `turn/start` during a turn) never sees them overlap.
#[test]
fn concurrent_codex_sends_are_queued_and_print_their_own_turn() {
    use std::io::{BufRead, BufReader};

    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());

    // A turn that stays open until its approval is answered.
    let mut run = ChildGuard(
        h7_codex(home.path())
            .args(["run", "--backend", "codex", "approve"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut run_stderr = BufReader::new(run.0.stderr.take().unwrap());
    let mut line = String::new();
    run_stderr.read_line(&mut line).unwrap();
    let id = line
        .trim()
        .strip_prefix("session ")
        .unwrap_or_else(|| panic!("no session line: {line:?}"))
        .to_string();

    let senders: Vec<_> = ["one", "two"]
        .into_iter()
        .map(|text| {
            ChildGuard(
                h7_codex(home.path())
                    .args(["send", &id, text])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap(),
            )
        })
        .collect();
    // Give both sends time to reach the server while the turn is open.
    std::thread::sleep(Duration::from_millis(500));

    let deadline = Instant::now() + Duration::from_secs(20);
    let approve = loop {
        let approve = h7_codex(home.path())
            .args(["approve", &id, "0"])
            .output()
            .unwrap();
        if approve.status.success() || Instant::now() >= deadline {
            break approve;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(approve.status.success(), "{}", describe(&approve));

    for (mut sender, text) in senders.into_iter().zip(["one", "two"]) {
        let status =
            exited_within(&mut sender.0, Duration::from_secs(20)).expect("send did not exit");
        let mut out = String::new();
        sender
            .0
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut out)
            .unwrap();
        assert!(status.success(), "send exited with {status}: {out}");
        assert_eq!(out, format!("> {text}\necho: {text}\n"));
    }
    let status = exited_within(&mut run.0, Duration::from_secs(20)).expect("run did not exit");
    assert!(status.success(), "run exited with {status}");
    // Wait for the second turn's completion, so a late violation would show.
    let log = wait_for_log(home.path(), &id, |log| {
        log.lines()
            .filter(|line| line.contains("\"turn_completed\""))
            .count()
            >= 2
    });
    assert!(!log.contains("protocol violation"), "{log}");
}

/// True when a process started from the executable `path` is still running.
#[cfg(unix)]
fn process_running(path: &Path) -> bool {
    Command::new("pgrep")
        .arg("-f")
        .arg(path)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg(windows)]
fn process_running(path: &Path) -> bool {
    let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
    let system = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let powershell = Path::new(&system)
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    let output = Command::new(powershell)
        .args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg(format!(
            "if (Get-Process -Name '{stem}' -ErrorAction SilentlyContinue) {{ 'running' }}"
        ))
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).contains("running")
}

/// `h7 server stop` with a Codex session open exits 0 promptly and takes the
/// whole process tree with it. The stand-in is copied to a name of its own so
/// that no other test's stand-in can be mistaken for it.
#[test]
fn server_stop_leaves_no_codex_process() {
    let home = tempfile::tempdir().unwrap();
    let guard = ServerGuard::new(home.path());

    let extension = fake_codex().extension().map(|e| e.to_owned());
    let mut copy = home.path().join(format!(
        "fake_codex_stop_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    if let Some(extension) = extension {
        copy.set_extension(extension);
    }
    std::fs::copy(fake_codex(), &copy).unwrap();

    let run = h7(home.path())
        .env("H7_CODEX_BIN", &copy)
        .args(["run", "--backend", "codex", "hello"])
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(0), "{}", describe(&run));
    assert!(process_running(&copy), "the stand-in is not running");

    let started = Instant::now();
    let stop = h7(home.path()).args(["server", "stop"]).output().unwrap();
    assert!(stop.status.success(), "{}", describe(&stop));
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "server stop took {:?}",
        started.elapsed()
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while process_running(&copy) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!process_running(&copy), "the stand-in outlived the server");
    drop(guard);
}

#[test]
fn help_lists_the_backend_flag() {
    let home = tempfile::tempdir().unwrap();
    let output = h7(home.path()).arg("--help").output().unwrap();
    assert!(output.status.success(), "{}", describe(&output));
    assert!(
        stdout(&output).contains("--backend"),
        "{}",
        describe(&output)
    );
}

#[test]
fn mcp_bridge_is_hidden_from_help() {
    let home = tempfile::tempdir().unwrap();
    let out = h7(home.path()).arg("--help").output().unwrap();
    assert!(out.status.success());
    assert!(!stdout(&out).contains("mcp-bridge"));
}

#[test]
fn mcp_bridge_without_a_server_fails_quietly_on_stdout() {
    let home = tempfile::tempdir().unwrap();
    let out = h7(home.path()).arg("mcp-bridge").output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("cannot reach the H7 server"),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

// ---- plugins --------------------------------------------------------------

/// Writes `<home>/plugins/<name>/init.luau`.
fn plugin(home: &Path, name: &str, source: &str) {
    let dir = home.join("plugins").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("init.luau"), source).unwrap();
}

/// Runs `plugin list` until it has a row for each of `names`, up to 10 s: the
/// server loads plugins in the background after it starts accepting clients.
/// Returns the last listing, which the caller asserts on.
fn wait_for_plugins(home: &Path, names: &[&str]) -> (Output, String) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let list = h7(home).args(["plugin", "list"]).output().unwrap();
        assert_eq!(list.status.code(), Some(0), "{}", describe(&list));
        let text = stdout(&list);
        let all = names
            .iter()
            .all(|name| text.lines().any(|l| l.starts_with(name)));
        if all || Instant::now() >= deadline {
            return (list, text);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

const SHOUT: &str =
    r#"h7.on("assistant_text", function(e) e.text = string.upper(e.text) return e end)"#;

#[test]
fn a_plugin_changes_what_run_prints() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());
    plugin(home.path(), "shout", SHOUT);

    let (output, _) = run_fake(home.path(), "hello");
    assert_eq!(output.status.code(), Some(0), "{}", describe(&output));
    assert_eq!(stdout(&output), "> hello\nECHO: HELLO\n");
}

#[test]
fn h7_disable_plugins_runs_the_server_without_them() {
    let home = tempfile::tempdir().unwrap();
    // Set on every command, the autostarted server included.
    let off = |args: &[&str]| {
        h7(home.path())
            .env("H7_DISABLE_PLUGINS", "1")
            .args(args)
            .output()
            .unwrap()
    };
    let _guard = ServerGuard::new(home.path());
    plugin(home.path(), "shout", SHOUT);

    let output = off(&["run", "--backend", "fake", "hello"]);
    assert_eq!(output.status.code(), Some(0), "{}", describe(&output));
    assert_eq!(stdout(&output), "> hello\necho: hello\n");
    let stop = off(&["server", "stop"]);
    assert!(stop.status.success(), "{}", describe(&stop));
}

#[test]
fn server_stop_with_a_loaded_plugin_is_prompt() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());
    plugin(home.path(), "shout", SHOUT);

    let start = h7(home.path()).args(["server", "start"]).output().unwrap();
    assert!(start.status.success(), "{}", describe(&start));
    // Loaded, as the name says: a stop during the initial load waits for it.
    let (list, text) = wait_for_plugins(home.path(), &["shout"]);
    assert!(text.contains("loaded"), "{}", describe(&list));

    let stop = h7(home.path()).args(["server", "stop"]).output().unwrap();
    assert!(stop.status.success(), "{}", describe(&stop));
    // Timed by the server's own log, from the request to the end: a clock in
    // the test would also count starting the `h7 server stop` process, which
    // takes seconds on a loaded machine. A plugin that did not stop would
    // hold the shutdown for its whole stop grace (2 s).
    wait_for_log_line(home.path(), "server stopped", Duration::from_secs(10));
    let log = std::fs::read_to_string(home.path().join("logs").join("server.log")).unwrap();
    let at = |needle: &str| {
        log.lines()
            .find(|line| line.contains(needle))
            .map(time_of_day)
            .unwrap_or_else(|| panic!("no `{needle}` in the log: {log}"))
    };
    // Across midnight, the end's time of day is the smaller.
    let took = (at("server stopped") - at("shutdown requested")).rem_euclid(86_400.0);
    assert!(took < 2.0, "the shutdown took {took} s: {log}");
    let status = h7(home.path()).args(["server", "status"]).output().unwrap();
    assert_eq!(status.status.code(), Some(1), "{}", describe(&status));
}

/// The time of day of a log line, in seconds: lines start with an RFC 3339
/// time in UTC, `2026-01-02T03:04:05.678901Z`.
fn time_of_day(line: &str) -> f64 {
    let time = line
        .split_once('T')
        .and_then(|(_, rest)| rest.split_once('Z'))
        .map(|(time, _)| time)
        .unwrap_or_else(|| panic!("no time in {line:?}"));
    time.split(':')
        .map(|part| part.parse::<f64>().unwrap())
        .fold(0.0, |total, part| total * 60.0 + part)
}

const NOTES: &str = r#"h7.command({ name = "notes", description = "Notes" }, function(ctx) end)"#;

#[test]
fn plugin_list_enable_disable_reload() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());
    plugin(home.path(), "notes", NOTES);

    let (list, text) = wait_for_plugins(home.path(), &["notes"]);
    let row = text
        .lines()
        .find(|l| l.starts_with("notes"))
        .unwrap_or_else(|| panic!("no notes plugin listed: {}", describe(&list)));
    assert!(row.contains("loaded") && row.contains("/notes"), "{text}");

    let json = h7(home.path())
        .args(["plugin", "list", "--json"])
        .output()
        .unwrap();
    let parsed: h7_protocol::plugin::PluginListResult =
        serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(parsed.plugins.len(), 1);
    assert_eq!(parsed.plugins[0].name, "notes");

    let off = h7(home.path())
        .args(["plugin", "disable", "notes"])
        .output()
        .unwrap();
    assert_eq!(off.status.code(), Some(0), "{}", describe(&off));
    assert_eq!(stdout(&off), "disabled notes\n");
    let list = h7(home.path()).args(["plugin", "list"]).output().unwrap();
    assert!(stdout(&list).contains("disabled"), "{}", describe(&list));
    let saved = std::fs::read_to_string(home.path().join("plugins.json")).unwrap();
    assert!(saved.contains("notes"), "{saved}");

    let on = h7(home.path())
        .args(["plugin", "enable", "notes"])
        .output()
        .unwrap();
    assert_eq!(stdout(&on), "enabled notes (loaded)\n", "{}", describe(&on));

    plugin(home.path(), "notes", "this is not luau (");
    let reload = h7(home.path())
        .args(["plugin", "reload", "notes"])
        .output()
        .unwrap();
    assert_eq!(reload.status.code(), Some(1), "{}", describe(&reload));
    // A single plugin that fails to load is refused by the server (PLUGIN_FAILED).
    assert!(
        stderr(&reload).contains("init.luau:1"),
        "{}",
        describe(&reload)
    );
}

#[test]
fn plugin_enable_of_an_unknown_name_fails() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());
    let out = h7(home.path())
        .args(["plugin", "enable", "nope"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", describe(&out));
    assert!(
        stderr(&out).contains("no plugin named nope"),
        "{}",
        describe(&out)
    );
}

#[test]
fn a_plugin_asks_for_approval_and_the_user_answers() {
    use std::io::Write;
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());
    plugin(home.path(), "g", NOTES);
    std::fs::write(
        home.path().join("plugins").join("g").join("plugin.toml"),
        "[permissions]\nexec = [\"git\"]\n",
    )
    .unwrap();

    let list = h7(home.path()).args(["plugin", "list"]).output().unwrap();
    let text = stdout(&list);
    let row = text.lines().find(|l| l.starts_with('g')).unwrap();
    assert!(row.contains("needs_approval"), "{text}");
    assert!(text.contains("\n  asks to: run git\n"), "{text}");

    // `n` refuses.
    let mut child = h7(home.path())
        .args(["plugin", "approve", "g"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"n\n").unwrap();
    let refused = child.wait_with_output().unwrap();
    assert_eq!(refused.status.code(), Some(1), "{}", describe(&refused));
    let text = stdout(&refused);
    assert!(text.contains("  - run git"), "{text}");
    assert!(text.contains("not approved"), "{text}");

    let yes = h7(home.path())
        .args(["plugin", "approve", "g", "--yes"])
        .output()
        .unwrap();
    assert_eq!(
        stdout(&yes),
        "plugin g asks to:\n  - run git\napproved g (loaded)\n",
        "{}",
        describe(&yes)
    );

    let deny = h7(home.path())
        .args(["plugin", "deny", "g"])
        .output()
        .unwrap();
    assert_eq!(
        stdout(&deny),
        "denied g (disabled)\n",
        "{}",
        describe(&deny)
    );

    let nope = h7(home.path())
        .args(["plugin", "approve", "nope", "--yes"])
        .output()
        .unwrap();
    assert_eq!(nope.status.code(), Some(1), "{}", describe(&nope));
    assert!(
        stderr(&nope).contains("no plugin named nope"),
        "{}",
        describe(&nope)
    );
}

#[test]
fn plugin_help_lists_the_subcommands() {
    let home = tempfile::tempdir().unwrap();
    let out = h7(home.path()).args(["plugin", "--help"]).output().unwrap();
    let text = stdout(&out);
    for sub in ["list", "reload", "enable", "disable", "approve", "deny"] {
        assert!(text.contains(sub), "{text}");
    }
}

// ---- the test-only example plugins, with the real binary -----------------

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../h7-plugin/tests/plugins/");

/// Copies the named fixture plugins into `<home>/plugins/`, by hand: H7
/// ships and installs none.
fn copy_fixtures(home: &Path, names: &[&str]) {
    for name in names {
        let dir = home.join("plugins").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        for part in ["init.luau", "plugin.toml"] {
            let from = format!("{FIXTURES}{name}/{part}");
            if Path::new(&from).exists() {
                std::fs::copy(&from, dir.join(part)).unwrap();
            }
        }
    }
}

#[test]
fn the_three_example_plugins_end_to_end() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());
    copy_fixtures(home.path(), &["redact", "notes", "auto-read"]);

    let (_list, text) = wait_for_plugins(home.path(), &["auto-read", "notes", "redact"]);
    for name in ["auto-read", "notes", "redact"] {
        let row = text
            .lines()
            .find(|l| l.starts_with(name))
            .unwrap_or_else(|| panic!("no row for {name}: {text}"));
        assert!(row.contains("loaded"), "{text}");
    }
    let notes = text.lines().find(|l| l.starts_with("notes")).unwrap();
    assert!(
        notes.contains("/notes") && notes.contains("note_add"),
        "{text}"
    );

    let (output, _) = run_fake(home.path(), "my key is sk-test-1234567890abcdef");
    assert_eq!(output.status.code(), Some(0), "{}", describe(&output));
    assert!(
        stdout(&output).contains("echo: my key is sk-***"),
        "{}",
        describe(&output)
    );
    // The prompt line is the user's own words; only the agent's lines are masked.
    assert!(
        stdout(&output)
            .lines()
            .filter(|l| !l.starts_with("> "))
            .all(|l| !l.contains("sk-test-")),
        "{}",
        describe(&output)
    );

    let (output, _) = run_fake(home.path(), "ask read");
    assert_eq!(output.status.code(), Some(0), "{}", describe(&output));
    assert!(
        stdout(&output).lines().any(|l| l == "approved"),
        "{}",
        describe(&output)
    );
}

/// What the bridge printed, one JSON value per line, and its exit status.
fn bridge(home: &Path, lines: &[&str]) -> (Vec<serde_json::Value>, Option<i32>, String) {
    use std::io::Write;
    let mut child = h7(home)
        .arg("mcp-bridge")
        .env_remove("H7_SESSION")
        .env_remove("H7_BRIDGE_TOKEN")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        // A server that is not there closes the pipe early: ignore that.
        let mut stdin = child.stdin.take().unwrap();
        for line in lines {
            let _ = writeln!(stdin, "{line}");
        }
    }
    let output = child.wait_with_output().unwrap();
    let replies = stdout(&output)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}")))
        .collect();
    (replies, output.status.code(), stderr(&output))
}

/// Started outside a session (no `H7_BRIDGE_TOKEN`, as from a shell the
/// agent runs), the bridge lists plugin tools but runs none: the server
/// refuses a call without a session's bridge token, so no call skips the
/// session's approval.
#[test]
fn the_bridge_runs_no_plugin_tool_outside_a_session() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());
    copy_fixtures(home.path(), &["notes"]);
    let start = h7(home.path()).args(["server", "start"]).output().unwrap();
    assert!(start.status.success(), "{}", describe(&start));

    let (replies, code, err) = bridge(
        home.path(),
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"note_add","arguments":{"text":"x"}}}"#,
        ],
    );
    assert_eq!(code, Some(0), "stderr: {err}");
    let by_id = |id: u64| replies.iter().find(|r| r["id"] == id).unwrap();
    let tools = by_id(2)["result"]["tools"].as_array().unwrap().clone();
    assert!(tools.iter().any(|t| t["name"] == "note_add"), "{tools:?}");
    let call = &by_id(3);
    assert!(call.get("result").is_none(), "{call}");
    let message = call["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains("session"), "{call}");

    let stop = h7(home.path()).args(["server", "stop"]).output().unwrap();
    assert!(stop.status.success(), "{}", describe(&stop));
    let (replies, code, err) = bridge(home.path(), &[]);
    assert_eq!(code, Some(1), "stderr: {err}");
    assert!(replies.is_empty());
}

// ---- plugin tools and plugins with the Codex backend ---------------------

/// Starts `h7 run --backend codex <prompt>` and returns it with its session id.
fn start_codex_run(home: &Path, prompt: &str) -> (ChildGuard, String) {
    use std::io::{BufRead, BufReader};
    let mut run = ChildGuard(
        h7_codex(home)
            .args(["run", "--backend", "codex", prompt])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut run_stderr = BufReader::new(run.0.stderr.take().unwrap());
    let mut line = String::new();
    run_stderr.read_line(&mut line).unwrap();
    let id = line
        .trim()
        .strip_prefix("session ")
        .unwrap_or_else(|| panic!("no session line: {line:?}"))
        .to_string();
    (run, id)
}

/// Answers approval `approval` of session `id` once it is pending.
fn answer_approval(home: &Path, id: &str, approval: &str, extra: &[&str]) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let out = h7_codex(home)
            .args(["approve", id, approval])
            .args(extra)
            .output()
            .unwrap();
        if out.status.success() {
            return;
        }
        assert!(Instant::now() < deadline, "{}", describe(&out));
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The text `run` printed, once it has exited.
fn finish_run(mut run: ChildGuard) -> (std::process::ExitStatus, String) {
    let status = exited_within(&mut run.0, Duration::from_secs(30))
        .expect("run did not exit after the approval");
    let mut out = String::new();
    run.0
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut out)
        .unwrap();
    (status, out)
}

#[test]
fn auto_read_does_not_approve_a_codex_command() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());
    copy_fixtures(home.path(), &["auto-read"]);

    // Every Codex command is `shell`, so a plugin that approves reads leaves
    // it for the user.
    let (run, id) = start_codex_run(home.path(), "approve");
    std::thread::sleep(Duration::from_millis(700));
    answer_approval(home.path(), &id, "0", &[]);
    let (status, out) = finish_run(run);
    assert!(status.success(), "{out}");
    assert!(out.contains("[approval 0]"), "{out}");
}

#[test]
fn config_get_set_unset_with_a_plugin_that_declares_settings() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());
    copy_fixtures(home.path(), &["configurable"]);
    let config = |args: &[&str]| {
        let mut full = vec!["config"];
        full.extend_from_slice(args);
        h7(home.path()).args(full).output().unwrap()
    };

    let all = config(&["get"]);
    assert_eq!(all.status.code(), Some(0), "{}", describe(&all));
    let text = stdout(&all);
    let keys: Vec<&str> = text
        .lines()
        .map(|l| l.split(" = ").next().unwrap())
        .collect();
    assert_eq!(
        keys,
        [
            "plugins.configurable.greeting",
            "plugins.configurable.level",
            "plugins.configurable.loud"
        ],
        "{text}"
    );

    let set = config(&["set", "plugins.configurable.loud", "true"]);
    assert_eq!(set.status.code(), Some(0), "{}", describe(&set));
    assert!(
        stdout(&set).starts_with("plugins.configurable.loud = true"),
        "{}",
        describe(&set)
    );
    let get = config(&["get", "plugins.configurable.loud"]);
    assert_eq!(stdout(&get), stdout(&set));
    let file = std::fs::read_to_string(home.path().join("config.toml")).unwrap();
    assert!(
        file.contains("[plugins.configurable]") && file.contains("loud = true"),
        "{file}"
    );

    let unset = config(&["unset", "plugins.configurable.loud"]);
    assert_eq!(unset.status.code(), Some(0), "{}", describe(&unset));
    assert_eq!(
        stdout(&unset).trim_end(),
        "plugins.configurable.loud = false  (default)"
    );

    let bad = config(&["set", "plugins.configurable.level", "max"]);
    assert_eq!(bad.status.code(), Some(1), "{}", describe(&bad));
    assert!(
        stderr(&bad).contains("expected one of: low, high"),
        "{}",
        describe(&bad)
    );
}

#[test]
fn config_without_plugins_says_so() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());
    let output = h7(home.path())
        .env("H7_DISABLE_PLUGINS", "1")
        .args(["config", "get"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", describe(&output));
    assert!(
        stderr(&output).contains("the server runs without plugins"),
        "{}",
        describe(&output)
    );
}

#[test]
fn permissions_and_settings_end_to_end() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());
    copy_fixtures(home.path(), &["observer", "configurable"]);

    let list = h7(home.path()).args(["plugin", "list"]).output().unwrap();
    assert_eq!(list.status.code(), Some(0), "{}", describe(&list));
    let text = stdout(&list);
    let row = |name: &str| {
        text.lines()
            .find(|l| l.starts_with(name))
            .unwrap_or_else(|| panic!("no row for {name}: {text}"))
            .to_owned()
    };
    assert!(row("observer").contains("needs_approval"), "{text}");
    assert!(
        text.contains("asks to: read sessions and their history"),
        "{text}"
    );
    assert!(row("configurable").contains("loaded"), "{text}");

    let approve = h7(home.path())
        .args(["plugin", "approve", "observer", "--yes"])
        .output()
        .unwrap();
    assert_eq!(approve.status.code(), Some(0), "{}", describe(&approve));
    assert!(
        stdout(&approve).contains("approved observer (loaded)"),
        "{}",
        describe(&approve)
    );

    let get = h7(home.path()).args(["config", "get"]).output().unwrap();
    assert_eq!(get.status.code(), Some(0), "{}", describe(&get));
    assert_eq!(stdout(&get).lines().count(), 3, "{}", describe(&get));
    for key in ["greeting", "level", "loud"] {
        assert!(
            stdout(&get).contains(&format!("plugins.configurable.{key}")),
            "{}",
            describe(&get)
        );
    }

    let (output, _) = run_fake(home.path(), "hello");
    assert_eq!(output.status.code(), Some(0), "{}", describe(&output));
    assert!(
        stdout(&output).contains("echo: hello"),
        "{}",
        describe(&output)
    );
    let stop = h7(home.path()).args(["server", "stop"]).output().unwrap();
    assert!(stop.status.success(), "{}", describe(&stop));

    // Without plugins there is nothing to configure.
    let off = h7(home.path())
        .env("H7_DISABLE_PLUGINS", "1")
        .args(["config", "get"])
        .output()
        .unwrap();
    assert_eq!(off.status.code(), Some(1), "{}", describe(&off));
    assert!(
        stderr(&off).contains("the server runs without plugins"),
        "{}",
        describe(&off)
    );
}
/// First run: the server writes a commented config.toml where H7 reads it,
/// and never replaces one the user has. It also makes the themes folder.
#[test]
fn the_first_server_start_writes_a_starter_config() {
    let home = tempfile::tempdir().unwrap();
    let _guard = ServerGuard::new(home.path());
    let start = h7(home.path()).args(["server", "start"]).output().unwrap();
    assert!(start.status.success(), "{}", describe(&start));
    let text = std::fs::read_to_string(home.path().join("config.toml")).unwrap();
    assert!(text.starts_with("# H7 settings"), "{text}");
    assert!(home.path().join("themes").is_dir());

    let stop = h7(home.path()).args(["server", "stop"]).output().unwrap();
    assert!(stop.status.success(), "{}", describe(&stop));
    std::fs::write(home.path().join("config.toml"), "[plugins.x]\na = 1\n").unwrap();
    let again = h7(home.path()).args(["server", "start"]).output().unwrap();
    assert!(again.status.success(), "{}", describe(&again));
    assert_eq!(
        std::fs::read_to_string(home.path().join("config.toml")).unwrap(),
        "[plugins.x]\na = 1\n"
    );
}

#[test]
fn plugin_types_writes_the_definitions() {
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let types = |extra: &[&str]| {
        h7(home.path())
            .args(["plugin", "types"])
            .args(extra)
            .arg(dir.path())
            .output()
            .unwrap()
    };
    let out = types(&[]);
    assert!(out.status.success(), "{}", describe(&out));
    let file = dir.path().join("h7.d.luau");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(
        text.starts_with("-- Generated by `h7 plugin types` for H7 plugin API 2. Do not edit.")
    );
    assert!(text.contains("declare h7: {"));
    assert!(stdout(&out).contains("luau-lsp.types.definitionFiles"));
    // Writing again over its own file is fine.
    let again = types(&[]);
    assert!(again.status.success(), "{}", describe(&again));
    // A file it did not write is kept unless --force.
    std::fs::write(&file, "-- mine\n").unwrap();
    let refused = types(&[]);
    assert_eq!(refused.status.code(), Some(1), "{}", describe(&refused));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "-- mine\n");
    let forced = types(&["--force"]);
    assert!(forced.status.success(), "{}", describe(&forced));
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .contains("declare h7")
    );
}

fn plugin_folder(init: &str, tests: &[(&str, &str)]) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("greeter");
    std::fs::create_dir_all(dir.join("tests")).unwrap();
    std::fs::write(dir.join("init.luau"), init).unwrap();
    for (name, text) in tests {
        std::fs::write(dir.join("tests").join(name), text).unwrap();
    }
    root
}

const GREETER: &str = r#"h7.command("hello", function(args, ctx) ctx.notice("hi " .. args) end)"#;

#[test]
fn plugin_test_passes_and_fails() {
    let home = tempfile::tempdir().unwrap();
    let good = plugin_folder(
        GREETER,
        &[(
            "hello.luau",
            r#"
t.test("hello greets", function()
    local s = t.session()
    t.command(s, "hello", "bob")
    t.wait_for(function() return t.notices(s)[1] == "[greeter] hi bob" end)
end)
t.test("the agent echoes", function()
    local s = t.session()
    local events = t.turn(s, "ping")
    t.ok(#events >= 2)
end)
t.test("scripted events", function()
    local s = t.session()
    local events = t.script(s, { { type = "assistant_text", text = "scripted", partial = false } })
    t.eq(events[2].text, "scripted")
end)
"#,
        )],
    );
    let out = h7(home.path())
        .args(["plugin", "test"])
        .arg(good.path().join("greeter"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", describe(&out));
    let text = stdout(&out);
    assert!(text.contains("ok   hello greets"), "{text}");
    assert!(text.contains("3 passed, 0 failed"), "{text}");

    let bad = plugin_folder(
        GREETER,
        &[("fail.luau", "t.test('wrong', function() t.eq(1, 2) end)\n")],
    );
    let out = h7(home.path())
        .args(["plugin", "test"])
        .arg(bad.path().join("greeter"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", describe(&out));
    let text = stdout(&out);
    assert!(text.contains("FAIL wrong"), "{text}");
    assert!(text.contains("tests/fail.luau:1"), "{text}");

    let none = plugin_folder(GREETER, &[]);
    let out = h7(home.path())
        .args(["plugin", "test"])
        .arg(none.path().join("greeter"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", describe(&out));
    // The user's home was not touched: the run had its own.
    assert!(!home.path().join("plugins").exists());
}

#[test]
fn plugin_test_files_require_the_plugins_libraries() {
    let home = tempfile::tempdir().unwrap();
    let root = plugin_folder(
        r#"local s = require("@strlib")
h7.command("hello", function(args, ctx) ctx.notice(s.shout(args)) end)"#,
        &[(
            "lib.luau",
            r#"
t.test("the library in the test", function()
    t.eq(require("@strlib").shout("hi"), "HI!")
end)
t.test("the library in the plugin", function()
    local s = t.session()
    t.command(s, "hello", "bob")
    t.wait_for(function() return t.notices(s)[1] == "[greeter] BOB!" end)
end)
"#,
        )],
    );
    let dir = root.path().join("greeter");
    std::fs::write(
        dir.join("plugin.toml"),
        "[plugin]\napi = 2\n\n[dependencies]\nstrlib = \"^1.0\"\n",
    )
    .unwrap();
    // The library sits next to the plugin, as in a repository of several plugins.
    let lib = root.path().join("strlib");
    std::fs::create_dir_all(lib.join("lib")).unwrap();
    std::fs::write(lib.join("init.luau"), "").unwrap();
    std::fs::write(
        lib.join("plugin.toml"),
        "[plugin]\napi = 2\nversion = \"1.0.0\"\n",
    )
    .unwrap();
    std::fs::write(
        lib.join("lib").join("init.luau"),
        "return { shout = function(s) return string.upper(s) .. \"!\" end }\n",
    )
    .unwrap();
    let out = h7(home.path())
        .args(["plugin", "test", "--yes"])
        .arg(&dir)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", describe(&out));
    assert!(
        stdout(&out).contains("2 passed, 0 failed"),
        "{}",
        describe(&out)
    );

    // A library found nowhere is a harness error naming it.
    std::fs::remove_dir_all(&lib).unwrap();
    let out = h7(home.path())
        .args(["plugin", "test", "--yes"])
        .arg(&dir)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", describe(&out));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("library strlib not found"),
        "{}",
        describe(&out)
    );
}

#[test]
fn plugin_test_asks_for_permissions_unless_yes() {
    let home = tempfile::tempdir().unwrap();
    let root = plugin_folder("", &[("a.luau", "t.test('x', function() end)\n")]);
    let dir = root.path().join("greeter");
    std::fs::write(dir.join("plugin.toml"), "[permissions]\nexec = [\"git\"]\n").unwrap();
    // stdin is null: the question reads EOF, which is "no".
    let out = h7(home.path())
        .args(["plugin", "test"])
        .arg(&dir)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", describe(&out));
    assert!(stdout(&out).contains("run git"), "{}", describe(&out));
    let out = h7(home.path())
        .args(["plugin", "test", "--yes"])
        .arg(&dir)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", describe(&out));
}
