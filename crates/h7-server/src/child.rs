//! Long-running child processes for plugins (`h7.process`, Task 8): output streamed line by line
//! or in chunks through bounded channels, stdin kept open for writing, the whole process tree
//! killed on `kill`, when the handle is dropped, or when the runtime goes away. The permission
//! check happens in the plugin host before this is called.
//!
//! Backpressure: a reader waits for room in its channel before it reads the pipe again. When the
//! consumer falls behind, the pipe fills and the child blocks in its next write; nothing is kept
//! beyond `queue` items of at most `line_bytes` (or `chunk_bytes`) each.

use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Mutex, PoisonError};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{ChildStdin, Command};
use tokio::sync::{mpsc, oneshot, watch};

use crate::tree::ProcessTree;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamMode {
    /// One item per line, without its `\n` (and a `\r` before it).
    Lines,
    /// Whatever one read of the pipe gave, at most `chunk_bytes`.
    Raw,
}

/// One program to keep running. `program` is already resolved and allowed.
#[derive(Debug, Clone)]
pub struct ChildRequest {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    /// Added to the inherited environment.
    pub env: Vec<(String, String)>,
    pub mode: StreamMode,
    /// A longer line is handed over in pieces of this size, each `partial`.
    pub line_bytes: usize,
    pub chunk_bytes: usize,
    /// Items waiting per stream before the pipe is no longer read.
    pub queue: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputItem {
    pub data: Vec<u8>,
    /// A piece of a line longer than `line_bytes`; the line goes on in the next item.
    pub partial: bool,
}

/// Closed when the program has closed its end of the pipe (normally: when it exits).
pub struct ChildOutput {
    pub stdout: mpsc::Receiver<OutputItem>,
    pub stderr: mpsc::Receiver<OutputItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChildExit {
    /// `None` when it was killed or ended by a signal.
    pub code: Option<i32>,
    /// It ended because of `kill` (or a dropped handle), not on its own.
    pub killed: bool,
}

const KILLED: ChildExit = ChildExit {
    code: None,
    killed: true,
};

/// A running program. Dropping it kills the whole tree.
pub struct ChildHandle {
    pid: Option<u32>,
    stdin: tokio::sync::Mutex<Option<ChildStdin>>,
    /// Sent (or dropped, with the handle) to kill the tree.
    kill: Mutex<Option<oneshot::Sender<()>>>,
    exit: watch::Receiver<Option<ChildExit>>,
}

/// Starts `request.program`. Call it inside a tokio runtime: the readers and the supervisor
/// run on it.
pub fn spawn(request: ChildRequest) -> io::Result<(ChildHandle, ChildOutput)> {
    let mut command = Command::new(&request.program);
    command
        .args(&request.args)
        .current_dir(&request.cwd)
        .envs(request.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    ProcessTree::prepare(&mut command);
    let mut child = command.spawn()?;
    let mut tree = ProcessTree::attach(&child, "process");
    let pid = child.id();
    let stdin = child.stdin.take();
    let queue = request.queue.max(1);
    let (out_tx, stdout) = mpsc::channel(queue);
    let (err_tx, stderr) = mpsc::channel(queue);
    spawn_reader(child.stdout.take(), out_tx, &request);
    spawn_reader(child.stderr.take(), err_tx, &request);
    let (kill_tx, kill_rx) = oneshot::channel::<()>();
    let (exit_tx, exit) = watch::channel(None);
    // The supervisor owns the child and the tree. If the runtime drops it, `kill_on_drop` and
    // the tree's own drop kill what is left.
    tokio::spawn(async move {
        let outcome = tokio::select! {
            status = child.wait() => {
                tree.child_reaped();
                ChildExit { code: status.ok().and_then(|s| s.code()), killed: false }
            }
            // Asked to kill, or the handle (and the sender with it) was dropped.
            _ = kill_rx => {
                tree.kill();
                let _ = child.kill().await;
                // Reaped: clears the tree, so its drop never signals a process group whose id
                // may already be reused.
                tree.child_reaped();
                KILLED
            }
        };
        let _ = exit_tx.send(Some(outcome));
    });
    Ok((
        ChildHandle {
            pid,
            stdin: tokio::sync::Mutex::new(stdin),
            kill: Mutex::new(Some(kill_tx)),
            exit,
        },
        ChildOutput { stdout, stderr },
    ))
}

impl ChildHandle {
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// Writes all of `data` to the program's stdin. `BrokenPipe` once stdin is closed.
    pub async fn write(&self, data: &[u8]) -> io::Result<()> {
        let mut stdin = self.stdin.lock().await;
        let Some(pipe) = stdin.as_mut() else {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "stdin is closed"));
        };
        pipe.write_all(data).await?;
        pipe.flush().await
    }

    /// Closes the program's stdin (it reads end of file). Waits for a write in progress.
    pub async fn close_stdin(&self) {
        self.stdin.lock().await.take();
    }

    /// Kills the whole tree; a no-op once it has exited.
    pub fn kill(&self) {
        let sender = self
            .kill
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(sender) = sender {
            let _ = sender.send(());
        }
    }

    /// How it ended, once it has.
    pub fn exit(&self) -> Option<ChildExit> {
        *self.exit.borrow()
    }

    pub async fn wait(&self) -> ChildExit {
        let mut exit = self.exit.clone();
        match exit.wait_for(Option::is_some).await {
            Ok(value) => value.unwrap_or(KILLED),
            // The supervisor is gone without a word: the runtime dropped it, and the child with it.
            Err(_) => KILLED,
        }
    }
}

fn spawn_reader<R>(pipe: Option<R>, tx: mpsc::Sender<OutputItem>, request: &ChildRequest)
where
    R: AsyncRead + Unpin + Send + 'static,
{
    let Some(pipe) = pipe else {
        return;
    };
    match request.mode {
        StreamMode::Lines => {
            tokio::spawn(read_lines(pipe, tx, request.line_bytes.max(1)));
        }
        StreamMode::Raw => {
            tokio::spawn(read_raw(pipe, tx, request.chunk_bytes.max(1)));
        }
    }
}

async fn read_raw<R: AsyncRead + Unpin>(mut pipe: R, tx: mpsc::Sender<OutputItem>, chunk: usize) {
    let mut buf = vec![0u8; chunk];
    loop {
        // Room first: while the consumer is behind, the pipe is not read.
        let Ok(permit) = tx.reserve().await else {
            return;
        };
        match pipe.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => permit.send(OutputItem {
                data: buf[..n].to_vec(),
                partial: false,
            }),
        }
    }
}

/// The next whole line of `pending` (or the next `max` bytes of a longer one), if there is one.
fn next_item(pending: &mut Vec<u8>, max: usize) -> Option<OutputItem> {
    match pending.iter().position(|b| *b == b'\n') {
        // The `\r` of a `\r\n` is not part of the line, so it does not count against `max`.
        Some(end) if end - usize::from(end > 0 && pending[end - 1] == b'\r') <= max => {
            let mut line: Vec<u8> = pending.drain(..=end).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            Some(OutputItem {
                data: line,
                partial: false,
            })
        }
        _ if pending.len() > max => Some(OutputItem {
            data: pending.drain(..max).collect(),
            partial: true,
        }),
        _ => None,
    }
}

async fn read_lines<R: AsyncRead + Unpin>(mut pipe: R, tx: mpsc::Sender<OutputItem>, max: usize) {
    let mut pending: Vec<u8> = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        // Everything already read goes out before the pipe is read again: `send` waits for room.
        while let Some(item) = next_item(&mut pending, max) {
            if tx.send(item).await.is_err() {
                return;
            }
        }
        match pipe.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => pending.extend_from_slice(&buf[..n]),
        }
    }
    // A last line without a newline, as it is: a `\r` there ends no line, so it stays.
    if !pending.is_empty() {
        let _ = tx
            .send(OutputItem {
                data: pending,
                partial: false,
            })
            .await;
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::Value;

    use super::*;
    use crate::backend::testing::{Grandchild, assert_gone, echo_lines};

    const WAIT: Duration = Duration::from_secs(15);

    fn request(mode: StreamMode) -> ChildRequest {
        ChildRequest {
            program: echo_lines().to_path_buf(),
            args: Vec::new(),
            cwd: std::env::temp_dir(),
            env: Vec::new(),
            mode,
            line_bytes: 64 * 1024,
            chunk_bytes: 64 * 1024,
            queue: 64,
        }
    }

    async fn next(rx: &mut mpsc::Receiver<OutputItem>) -> OutputItem {
        tokio::time::timeout(WAIT, rx.recv())
            .await
            .expect("output in time")
            .expect("the stream is still open")
    }

    async fn next_line(rx: &mut mpsc::Receiver<OutputItem>) -> String {
        String::from_utf8(next(rx).await.data).unwrap()
    }

    fn child_pid(line: &str) -> u32 {
        let value: Value = serde_json::from_str(line).unwrap();
        u32::try_from(value["child_pid"].as_u64().unwrap()).unwrap()
    }

    #[tokio::test]
    async fn lines_stdin_stderr_and_the_exit_code() {
        let (child, mut out) = spawn(request(StreamMode::Lines)).unwrap();
        assert!(child.pid().is_some());
        assert_eq!(next_line(&mut out.stdout).await, r#"{"ready":true}"#);
        // A CR before the newline is not part of the line.
        child.write(b"hello\r\nstderr oops\n").await.unwrap();
        assert_eq!(next_line(&mut out.stdout).await, "hello");
        assert_eq!(next_line(&mut out.stdout).await, "stderr oops");
        assert_eq!(next_line(&mut out.stderr).await, "oops");
        assert_eq!(child.exit(), None);
        child.write(b"quit\n").await.unwrap();
        let exit = tokio::time::timeout(WAIT, child.wait()).await.unwrap();
        assert_eq!(
            exit,
            ChildExit {
                code: Some(3),
                killed: false
            }
        );
        assert_eq!(child.exit(), Some(exit));
    }

    #[tokio::test]
    async fn closing_stdin_ends_a_program_that_reads_to_the_end() {
        let (child, mut out) = spawn(request(StreamMode::Lines)).unwrap();
        next_line(&mut out.stdout).await; // ready
        child.write(b"one\n").await.unwrap();
        child.close_stdin().await;
        assert_eq!(next_line(&mut out.stdout).await, "one");
        let exit = tokio::time::timeout(WAIT, child.wait()).await.unwrap();
        assert_eq!(exit.code, Some(0));
        let error = child.write(b"two\n").await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    }

    #[tokio::test]
    async fn raw_mode_hands_over_chunks() {
        let (child, mut out) = spawn(request(StreamMode::Raw)).unwrap();
        child.write(b"burst 3\n").await.unwrap();
        let mut all = Vec::new();
        while let Some(item) = tokio::time::timeout(WAIT, out.stdout.recv()).await.unwrap() {
            assert!(!item.partial);
            all.extend_from_slice(&item.data);
        }
        let text = String::from_utf8(all).unwrap();
        assert!(text.contains("line 0") && text.contains("line 2"), "{text}");
        assert_eq!(
            tokio::time::timeout(WAIT, child.wait()).await.unwrap().code,
            Some(0)
        );
    }

    #[tokio::test]
    async fn long_lines_arrive_in_pieces() {
        let (child, mut out) = spawn(ChildRequest {
            line_bytes: 4,
            ..request(StreamMode::Lines)
        })
        .unwrap();
        child.write(b"abcdefghij\n").await.unwrap();
        // The ready line (14 bytes) comes first, in four pieces.
        let mut items = Vec::new();
        for _ in 0..7 {
            let item = next(&mut out.stdout).await;
            items.push((String::from_utf8(item.data).unwrap(), item.partial));
        }
        assert_eq!(
            items,
            [
                ("{\"re".to_owned(), true),
                ("ady\"".to_owned(), true),
                (":tru".to_owned(), true),
                ("e}".to_owned(), false),
                ("abcd".to_owned(), true),
                ("efgh".to_owned(), true),
                ("ij".to_owned(), false),
            ]
        );
        child.kill();
    }

    #[tokio::test]
    async fn a_consumer_that_falls_behind_blocks_the_program() {
        let (child, mut out) = spawn(ChildRequest {
            queue: 2,
            ..request(StreamMode::Lines)
        })
        .unwrap();
        child.write(b"burst 200000\n").await.unwrap();
        // About 2 MB of output and nobody reads: the queue fills, then the pipe, then the
        // program blocks in a write and cannot finish.
        tokio::time::sleep(Duration::from_millis(800)).await;
        assert_eq!(
            child.exit(),
            None,
            "the program finished although nobody read its output"
        );
        let mut lines = 0;
        while let Some(item) = tokio::time::timeout(WAIT, out.stdout.recv()).await.unwrap() {
            assert!(!item.partial);
            lines += 1;
        }
        // The ready line, the echoed command, then line 0 to line 199999: nothing was lost.
        assert_eq!(lines, 200_002);
        assert_eq!(
            tokio::time::timeout(WAIT, child.wait()).await.unwrap().code,
            Some(0)
        );
    }

    #[tokio::test]
    async fn kill_takes_the_whole_tree() {
        let (child, mut out) = spawn(request(StreamMode::Lines)).unwrap();
        next_line(&mut out.stdout).await; // ready
        child.write(b"spawn-child\n").await.unwrap();
        assert_eq!(next_line(&mut out.stdout).await, "spawn-child");
        let grandchild = Grandchild::watch(child_pid(&next_line(&mut out.stdout).await));
        child.kill();
        let exit = tokio::time::timeout(WAIT, child.wait()).await.unwrap();
        assert_eq!(
            exit,
            ChildExit {
                code: None,
                killed: true
            }
        );
        assert_gone(&grandchild).await;
    }

    #[tokio::test]
    async fn dropping_the_handle_takes_the_whole_tree() {
        let (child, mut out) = spawn(request(StreamMode::Lines)).unwrap();
        next_line(&mut out.stdout).await; // ready
        child.write(b"spawn-child\n").await.unwrap();
        next_line(&mut out.stdout).await; // the echo
        let grandchild = Grandchild::watch(child_pid(&next_line(&mut out.stdout).await));
        let direct = Grandchild::watch(child.pid().unwrap());
        drop(child);
        assert_gone(&direct).await;
        assert_gone(&grandchild).await;
    }

    #[test]
    fn a_crlf_line_of_exactly_max_bytes_is_whole() {
        let mut pending = b"abcd\r\nef".to_vec();
        assert_eq!(
            next_item(&mut pending, 4),
            Some(OutputItem {
                data: b"abcd".to_vec(),
                partial: false
            })
        );
        assert_eq!(next_item(&mut pending, 4), None);
        assert_eq!(pending, b"ef");
    }

    #[tokio::test]
    async fn a_last_line_keeps_its_carriage_return() {
        let (tx, mut rx) = mpsc::channel(4);
        read_lines(&b"one\r\ntwo\r"[..], tx, 64).await;
        assert_eq!(next(&mut rx).await.data, b"one");
        assert_eq!(next(&mut rx).await.data, b"two\r");
        assert!(rx.recv().await.is_none());
    }

    #[tokio::test]
    async fn environment_and_missing_programs() {
        assert!(
            spawn(ChildRequest {
                program: "/no/such/program".into(),
                ..request(StreamMode::Lines)
            })
            .is_err()
        );
        // The variables reach the program.
        let (child, mut out) = spawn(ChildRequest {
            env: vec![("H7_TEST_VALUE".into(), "seen".into())],
            ..request(StreamMode::Lines)
        })
        .unwrap();
        assert_eq!(next_line(&mut out.stdout).await, r#"{"ready":true}"#);
        child.write(b"env H7_TEST_VALUE\n").await.unwrap();
        assert_eq!(next_line(&mut out.stdout).await, "env H7_TEST_VALUE");
        assert_eq!(next_line(&mut out.stdout).await, "seen");
        child.kill();
        assert!(
            tokio::time::timeout(WAIT, child.wait())
                .await
                .unwrap()
                .killed
        );
    }
}
