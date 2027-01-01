//! The TS SDK against the real gateway (Plan 12 Task 10). Each test serves a
//! gateway and runs `sdk/ts/e2e/gateway.e2e.ts` against it, one line per step
//! on stdin and stdout. Both need Bun: the nightly deep suite provides it
//! (`H7_SDK_BUN`); by hand, run `sdk/ts/scripts/e2e.sh`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::gateway_support;

use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use h7_wire::Transport;
use h7_wire::transport::pipe::PipeTransport;
use h7_wire::transport::ws::WsTransport;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

use gateway_support::*;

/// `sdk/ts`, where the TS side runs.
fn sdk_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../sdk/ts")
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

/// Serves a gateway on `transport`, runs e2e/gateway.e2e.ts against it, and
/// answers its APPEND lines until it says PASS or FAIL.
async fn run_ts(transport: Arc<dyn Transport>, listen: &str) {
    let s = serve(transport, listen).await;
    let bun = std::env::var("H7_SDK_BUN").unwrap_or_else(|_| "bun".into());
    let mut child = Command::new(bun)
        .arg("e2e/gateway.e2e.ts")
        .current_dir(sdk_dir())
        .env("H7_E2E_ENDPOINT", &s.endpoint)
        .env("H7_E2E_HOME", s.home.path())
        .env("H7_E2E_CLIENT", ME)
        .env("H7_E2E_THREAD", T1)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .expect("H7_SDK_BUN or bun on PATH");
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap()).lines();
    let t1 = a(T1);
    // No deadline here: the TS side has its own per-step waits, and a hang
    // shows as the job's timeout.
    let verdict = async {
        while let Some(line) = out.next_line().await.unwrap() {
            eprintln!("ts: {line}");
            if let Some(rest) = line.strip_prefix("APPEND ") {
                let (kind, hex) = rest.split_once(' ').unwrap();
                s.log.append(&t1, kind, unhex(hex)).await;
                s.rep.appended(&t1);
                stdin.write_all(b"OK\n").await.unwrap();
            } else if line == "PASS" || line.starts_with("FAIL") {
                return line;
            }
        }
        "FAIL the TS side exited without a verdict".to_string()
    }
    .await;
    assert_eq!(verdict, "PASS");
    assert!(child.wait().await.unwrap().success());
    assert!(s.clients.sends.load(Ordering::Relaxed) > 0);
    // The prompt desk passed exactly one winning answer per prompt (p1, p2)
    // on to the thread's owner: first answer wins (spec 9.3), even when the
    // answer to p2 was resent across a drop and then sent again.
    assert_eq!(s.server.calls_to(&t1), 2, "one prompt.reply per prompt");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "nightly"]
async fn the_ts_sdk_over_websocket() {
    run_ts(Arc::new(WsTransport::new(16 << 20)), "ws:127.0.0.1:0").await;
}

/// The TUI's default transport: LEB128 frames over Plan 3's interprocess
/// listener (a Unix socket on Linux, a named pipe on Windows).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "nightly"]
async fn the_ts_sdk_over_the_local_pipe() {
    let dir = tempfile::tempdir().unwrap();
    let listen = if cfg!(windows) {
        // Named pipes are global: a unique name keeps parallel runs apart.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        format!("pipe:h7-e2e-{}-{nanos}", std::process::id())
    } else {
        // The transport makes `run` private (0700); a temp dir itself may
        // be readable by others, which the transport refuses.
        format!("pipe:{}", dir.path().join("run/h7.sock").display())
    };
    run_ts(Arc::new(PipeTransport::new(16 << 20)), &listen).await;
}
