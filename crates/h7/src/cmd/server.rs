//! `h7 server run|start|status|stop|restart|logs`.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use clap::Subcommand;
use h7_client::{Client, ClientError, ConnectOptions};
use h7_plugin::manager::{ManagerOptions, PluginManager};
use h7_protocol::methods::{ClientKind, Empty, ServerShutdownParams, ServerStatusResult, method};
use h7_protocol::{paths, transport};
use h7_server::ServerConfig;
use h7_server::plugins::PluginHost;

/// How long `stop` waits for the server to stop accepting connections.
const STOP_TIMEOUT: Duration = Duration::from_secs(3);
/// How many lines of the log `logs` prints: its last ones.
const LOG_TAIL_LINES: usize = 100;
/// How often `logs -f` looks for more.
const LOG_POLL: Duration = Duration::from_millis(200);

#[derive(Debug, Subcommand)]
pub enum ServerCommand {
    /// Run the server in the foreground (what auto-start spawns).
    Run {
        /// The caller holds the `server.lock` file lock and keeps it until
        /// this server accepts connections, so the server must not wait for
        /// it. Passed by a client that auto-starts the server.
        #[arg(long, hide = true)]
        lock_held: bool,
    },
    /// Start the server in the background if it is not running.
    Start,
    /// Show whether the server is running.
    Status,
    /// Stop the server. Sessions are suspended and come back with the next
    /// server, unless --close is given.
    Stop {
        /// Close every session for good instead of suspending it.
        #[arg(long)]
        close: bool,
    },
    /// Stop the server, then start it again; sessions come back suspended.
    Restart,
    /// Print the end of the server's log.
    Logs {
        /// Keep printing what the server logs, until Ctrl+C.
        #[arg(short, long)]
        follow: bool,
    },
}

pub fn run(command: ServerCommand) -> anyhow::Result<ExitCode> {
    match command {
        ServerCommand::Run { lock_held } => block_on(run_foreground(lock_held)),
        ServerCommand::Start => block_on(start()),
        ServerCommand::Status => block_on(status()),
        ServerCommand::Stop { close } => block_on(stop(close)),
        ServerCommand::Restart => block_on(async {
            let _stopped = stop(false).await?;
            start().await
        }),
        // Reads a file: needs neither a runtime nor a server.
        ServerCommand::Logs { follow } => logs(follow),
    }
}

/// Runs `command` on a runtime of its own.
fn block_on(command: impl Future<Output = anyhow::Result<ExitCode>>) -> anyhow::Result<ExitCode> {
    super::runtime()?.block_on(command)
}

/// Prints the last `LOG_TAIL_LINES` lines of the server's log, then, with
/// `follow`, whatever is appended to it, until the process is stopped or
/// nobody reads its output any more.
fn logs(follow: bool) -> anyhow::Result<ExitCode> {
    let path = paths::logs_dir().join("server.log");
    let mut file = match File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            eprintln!(
                "no server log at {}: no server has run for this home",
                path.display()
            );
            return Ok(ExitCode::FAILURE);
        }
        Err(error) => {
            return Err(anyhow::Error::new(error).context(format!("open {}", path.display())));
        }
    };
    let mut out = io::stdout().lock();
    let mut offset = tail_start(&mut file, LOG_TAIL_LINES)
        .with_context(|| format!("read {}", path.display()))?;
    loop {
        match copy_new(&mut file, &mut offset, &mut out) {
            Ok(()) => {}
            // Whoever read our output has gone: nothing is left to do.
            Err(CopyError::ReaderGone) => return Ok(ExitCode::SUCCESS),
            Err(CopyError::Write(error)) => {
                return Err(anyhow::Error::new(error).context("write the log to stdout"));
            }
            Err(CopyError::Read(error)) => {
                return Err(anyhow::Error::new(error).context(format!("read {}", path.display())));
            }
        }
        if !follow {
            return Ok(ExitCode::SUCCESS);
        }
        std::thread::sleep(LOG_POLL);
    }
}

/// Where the last `lines` lines of `file` start: 0 if it has no more than
/// that. A last line without a newline counts as a line.
fn tail_start<F: Read + Seek>(file: &mut F, lines: usize) -> io::Result<u64> {
    const BLOCK: u64 = 8 * 1024;
    let len = file.seek(SeekFrom::End(0))?;
    let mut block = vec![0u8; BLOCK as usize];
    // Line ends seen so far, walking back from the end. The one that ends
    // the last line is not the start of a line we want.
    let mut seen = 0usize;
    let mut end = len;
    while end > 0 {
        let start = end.saturating_sub(BLOCK);
        // At most `BLOCK` bytes, so it fits.
        let size = usize::try_from(end - start).unwrap_or(block.len());
        let block = &mut block[..size];
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(block)?;
        for (index, &byte) in block.iter().enumerate().rev() {
            let at = start + index as u64;
            if byte != b'\n' || at + 1 == len {
                continue;
            }
            seen += 1;
            if seen == lines {
                return Ok(at + 1);
            }
        }
        end = start;
    }
    Ok(0)
}

/// Which side of `copy_new` failed.
#[derive(Debug)]
enum CopyError {
    Read(io::Error),
    /// Nothing reads the output any more (a broken pipe).
    ReaderGone,
    /// The output failed otherwise.
    Write(io::Error),
}

impl CopyError {
    fn writing(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::BrokenPipe {
            CopyError::ReaderGone
        } else {
            CopyError::Write(error)
        }
    }
}

/// Writes to `out` what `file` holds from `offset` on, and moves `offset` to
/// the end of what was written. A file that has become shorter than `offset`
/// was truncated or replaced: it is read from its start again.
fn copy_new<F: Read + Seek>(
    file: &mut F,
    offset: &mut u64,
    out: &mut impl Write,
) -> Result<(), CopyError> {
    let len = file.seek(SeekFrom::End(0)).map_err(CopyError::Read)?;
    if len < *offset {
        *offset = 0;
    }
    file.seek(SeekFrom::Start(*offset))
        .map_err(CopyError::Read)?;
    let mut block = [0u8; 8 * 1024];
    loop {
        let read = match file.read(&mut block) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(CopyError::Read(error)),
        };
        out.write_all(&block[..read]).map_err(CopyError::writing)?;
        *offset += read as u64;
    }
    out.flush().map_err(CopyError::writing)
}

async fn run_foreground(lock_held: bool) -> anyhow::Result<ExitCode> {
    // First run: a commented config.toml where H7 reads it (never replacing
    // one). Best effort: a read-only home must not stop the server.
    let _ = h7_profile::starter::write_starter_config(&paths::config_file());
    // The themes folder too: plugins write only into folders that exist, and
    // the TUI and `h7 theme` read theme files from here.
    let _ = std::fs::create_dir_all(paths::home_dir().join("themes"));
    let enable_fake_backend = std::env::var("H7_ENABLE_FAKE_BACKEND").is_ok_and(|v| v == "1");
    // The way out when a plugin makes the server unusable.
    let plugins_off = std::env::var("H7_DISABLE_PLUGINS").is_ok_and(|v| v == "1");
    let plugins: Option<Arc<dyn PluginHost>> = if plugins_off {
        None
    } else {
        Some(PluginManager::new(ManagerOptions::from_home()))
    };
    h7_server::run(ServerConfig {
        enable_fake_backend,
        handle_signals: true,
        take_start_lock: !lock_held,
        plugins,
        bridge_exe: std::env::current_exe().ok(),
        // H7_NO_WATCH=1 turns hot reload of plugins off.
        watch_plugins: !std::env::var("H7_NO_WATCH").is_ok_and(|v| v == "1"),
        os_fallback: h7_server::os_bridge::OsFallback::Native,
    })
    .await?;
    Ok(ExitCode::SUCCESS)
}

fn options(autostart: bool) -> ConnectOptions {
    ConnectOptions {
        autostart,
        kind: ClientKind::Cli,
        capabilities: vec![],
    }
}

async fn server_status(client: &Client) -> anyhow::Result<ServerStatusResult> {
    client
        .request(method::SERVER_STATUS, Empty {})
        .await
        .context("server.status failed")
}

async fn start() -> anyhow::Result<ExitCode> {
    let client = Client::connect(options(true)).await?;
    let status = server_status(&client).await?;
    println!("server running (pid {})", status.pid);
    Ok(ExitCode::SUCCESS)
}

async fn status() -> anyhow::Result<ExitCode> {
    let client = match Client::connect(options(false)).await {
        Ok(client) => client,
        Err(ClientError::NotRunning) => {
            println!("server not running");
            return Ok(ExitCode::FAILURE);
        }
        Err(e) => return Err(e.into()),
    };
    let s = server_status(&client).await?;
    println!("server running");
    println!("version: {}", s.server_version);
    println!("pid: {}", s.pid);
    println!("uptime: {}s", s.uptime_ms / 1000);
    println!("clients: {}", s.clients);
    println!("sessions: {}", s.sessions);
    Ok(ExitCode::SUCCESS)
}

async fn stop(close_sessions: bool) -> anyhow::Result<ExitCode> {
    let client = match Client::connect(options(false)).await {
        Ok(client) => client,
        Err(ClientError::NotRunning) => {
            println!("server not running");
            return Ok(ExitCode::SUCCESS);
        }
        Err(e) => return Err(e.into()),
    };
    // A server that closes the connection before its reply arrives is
    // stopping all the same; the wait below confirms that it has stopped.
    match client
        .request::<_, Empty>(
            method::SERVER_SHUTDOWN,
            ServerShutdownParams { close_sessions },
        )
        .await
    {
        Ok(Empty {}) | Err(ClientError::Closed) => {}
        Err(e) => return Err(anyhow::Error::new(e).context("server.shutdown failed")),
    }
    // Close our own connection so the server's drain does not wait on it.
    drop(client);

    wait_stopped(transport::connect, STOP_TIMEOUT).await?;
    println!("server stopped");
    Ok(ExitCode::SUCCESS)
}

/// Calls `probe` (a connect) until it fails the way it does when no server
/// is listening. Only that counts as stopped. Any other failure (a
/// permission error, a pipe that is busy while the server closes, ...) says
/// nothing either way, so the probe is tried again; if the last try before
/// the deadline still failed like that, its error is returned.
async fn wait_stopped<T, F>(mut probe: impl FnMut() -> F, timeout: Duration) -> anyhow::Result<()>
where
    F: Future<Output = std::io::Result<T>>,
{
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let unclear = match probe().await {
            Ok(_) => None,
            Err(error) if h7_client::means_not_running(&error) => return Ok(()),
            Err(error) => Some(error),
        };
        if tokio::time::Instant::now() >= deadline {
            return Err(match unclear {
                None => anyhow::anyhow!("the server did not stop within {timeout:?}"),
                Some(error) => {
                    anyhow::Error::new(error).context("cannot tell whether the server has stopped")
                }
            });
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::io::{Error, ErrorKind};

    use h7_protocol::PROTOCOL_VERSION;
    use h7_protocol::codec::{MessageReader, write_message};
    use h7_protocol::methods::HelloResult;
    use h7_protocol::rpc::{Message, Response};
    use h7_protocol::test_support::TempHome;

    use super::*;

    #[test]
    fn the_tail_starts_at_the_first_of_the_last_lines() {
        let tail = |text: &str, lines: usize| {
            let mut file = std::io::Cursor::new(text.as_bytes().to_vec());
            let start = tail_start(&mut file, lines).unwrap();
            text[usize::try_from(start).unwrap()..].to_owned()
        };
        assert_eq!(tail("a\nb\nc\n", 2), "b\nc\n");
        assert_eq!(tail("a\nb\nc\n", 1), "c\n");
        // No more lines than asked for: all of it.
        assert_eq!(tail("a\nb\nc\n", 3), "a\nb\nc\n");
        assert_eq!(tail("a\nb\nc\n", 100), "a\nb\nc\n");
        assert_eq!(tail("", 5), "");
        // A last line still being written counts as a line.
        assert_eq!(tail("a\nb\nc", 2), "b\nc");
        // Empty lines are lines.
        assert_eq!(tail("a\n\n\n", 2), "\n\n");

        // Across the blocks it is read in: 3 000 lines of 10 bytes.
        let long: String = (0..3_000).map(|n| format!("line {n:04}\n")).collect();
        let last = tail(&long, 1_500);
        assert_eq!(last.lines().count(), 1_500);
        assert!(last.starts_with("line 1500\n"), "{}", &last[..20]);
        assert!(long.ends_with(&last));
    }

    #[test]
    fn copying_goes_on_from_the_offset_and_starts_over_after_a_truncation() {
        let mut file = std::io::Cursor::new(b"one\ntwo\n".to_vec());
        let mut offset = 4;
        let mut out = Vec::new();
        copy_new(&mut file, &mut offset, &mut out).unwrap();
        assert_eq!((out.as_slice(), offset), (&b"two\n"[..], 8));

        // Nothing new: nothing written.
        copy_new(&mut file, &mut offset, &mut out).unwrap();
        assert_eq!((out.as_slice(), offset), (&b"two\n"[..], 8));

        // More, half a line of it: written as far as it goes.
        file.get_mut().extend_from_slice(b"three\nfo");
        copy_new(&mut file, &mut offset, &mut out).unwrap();
        assert_eq!((out.as_slice(), offset), (&b"two\nthree\nfo"[..], 16));

        // A shorter file is a new one.
        *file.get_mut() = b"new\n".to_vec();
        out.clear();
        copy_new(&mut file, &mut offset, &mut out).unwrap();
        assert_eq!((out.as_slice(), offset), (&b"new\n"[..], 4));
    }

    /// Output that fails with `kind` on every write.
    struct Failing(ErrorKind);
    impl Write for Failing {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(Error::from(self.0))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// A reader that went away is told apart from a log that cannot be read.
    #[test]
    fn a_closed_output_means_the_reader_has_gone() {
        let mut file = std::io::Cursor::new(b"one\n".to_vec());
        let result = copy_new(&mut file, &mut 0, &mut Failing(ErrorKind::BrokenPipe));
        assert!(matches!(result, Err(CopyError::ReaderGone)), "{result:?}");
    }

    /// Any other failure to write (a full disk, say) is an error, not the
    /// end of the reader.
    #[test]
    fn another_write_failure_is_an_error() {
        let mut file = std::io::Cursor::new(b"one\n".to_vec());
        let result = copy_new(&mut file, &mut 0, &mut Failing(ErrorKind::StorageFull));
        assert!(
            matches!(&result, Err(CopyError::Write(error)) if error.kind() == ErrorKind::StorageFull),
            "{result:?}"
        );
    }

    fn failing(kind: ErrorKind) -> impl FnMut() -> std::future::Ready<std::io::Result<()>> {
        move || std::future::ready(Err(Error::from(kind)))
    }

    const SHORT: Duration = Duration::from_millis(120);

    #[tokio::test]
    async fn a_missing_or_refusing_socket_means_stopped() {
        wait_stopped(failing(ErrorKind::NotFound), SHORT)
            .await
            .unwrap();
        wait_stopped(failing(ErrorKind::ConnectionRefused), SHORT)
            .await
            .unwrap();
    }

    /// An error that says nothing about whether a server is listening must
    /// not be reported as "stopped".
    #[tokio::test]
    async fn another_probe_error_is_not_taken_for_stopped() {
        let error = wait_stopped(failing(ErrorKind::PermissionDenied), SHORT)
            .await
            .expect_err("a permission error is not a stopped server");
        let io = error
            .downcast_ref::<Error>()
            .expect("the probe error is not in the chain");
        assert_eq!(io.kind(), ErrorKind::PermissionDenied);
    }

    /// Such an error can be passing (a busy pipe while the server closes).
    #[tokio::test]
    async fn a_passing_probe_error_does_not_fail_the_stop() {
        let mut calls = 0;
        let probe = move || {
            calls += 1;
            let kind = if calls == 1 {
                ErrorKind::PermissionDenied
            } else {
                ErrorKind::NotFound
            };
            std::future::ready(Err::<(), _>(Error::from(kind)))
        };
        wait_stopped(probe, Duration::from_secs(5)).await.unwrap();
    }

    #[tokio::test]
    async fn a_server_that_keeps_accepting_is_a_timeout() {
        let error = wait_stopped(|| std::future::ready(Ok(())), SHORT)
            .await
            .expect_err("the server never stopped");
        assert!(error.to_string().contains("did not stop"), "{error}");
    }

    /// A server that goes away before its reply to `server.shutdown` reaches
    /// us has still stopped: `stop` must report success.
    #[tokio::test]
    async fn stop_succeeds_when_the_connection_closes_before_the_reply() {
        let _home = TempHome::new();
        let listener = transport::bind().unwrap();
        let server = tokio::spawn(async move {
            let stream = listener.accept().await.unwrap();
            let (read, mut write) = tokio::io::split(stream);
            let mut reader = MessageReader::new(read);
            let Ok(Some(Message::Request(hello))) = reader.next().await else {
                panic!("expected hello");
            };
            let result = HelloResult {
                protocol_version: PROTOCOL_VERSION,
                server_version: "test".into(),
                client_id: 1,
                capabilities: vec![],
            };
            let response = Response::ok(hello.id, serde_json::to_value(result).unwrap());
            write_message(&mut write, &Message::Response(response))
                .await
                .unwrap();
            let Ok(Some(Message::Request(request))) = reader.next().await else {
                panic!("expected server.shutdown");
            };
            assert_eq!(request.method, method::SERVER_SHUTDOWN);
            // Listener and connection drop here, unanswered.
        });

        let code = stop(false).await.expect("stop must succeed");
        assert_eq!(format!("{code:?}"), format!("{:?}", ExitCode::SUCCESS));
        server.await.unwrap();
    }
}
