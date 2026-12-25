//! `spike-bench --quick --out` writes valid JSON with every key.

use std::process::Command;

use serde_json::Value;

/// The plan's keys. The binary keeps its own copy (a bin crate's items
/// are not reachable from here); a mismatch fails this test loudly.
const REQUIRED: &[&str] = &[
    "local_msg_us_p50",
    "local_msg_us_p99",
    "send_accepted_ms_p50_1",
    "send_accepted_ms_p99_1",
    "send_accepted_ms_p50_10",
    "send_accepted_ms_p99_10",
    "send_accepted_ms_p50_50",
    "send_accepted_ms_p99_50",
    "syncs_on_send_path",
    "wake_cold_ms_p50",
    "wake_cold_ms_p99",
    "cold_threads",
    "rss_mb_cold",
    "warm_kb_per_thread",
    "reconnect_entries",
    "reconnect_total",
    "startup_ms",
];

fn quick(runtime: &str) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("r.json");
    let run = Command::new(env!("CARGO_BIN_EXE_spike-bench"))
        .args(["--runtime", runtime, "--quick", "--out"])
        .arg(&out)
        .arg("--work")
        .arg(dir.path().join("work"))
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "spike-bench failed: {}\nstdout:\n{}\nstderr:\n{}",
        run.status,
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let text = std::fs::read_to_string(&out).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn check(runtime: &str) {
    let v = quick(runtime);
    for key in REQUIRED {
        let n = v[key].as_f64();
        assert!(
            n.is_some_and(f64::is_finite),
            "{runtime}: key {key} missing or not a finite number: {}",
            v[key]
        );
    }
    assert_eq!(v["runtime"], runtime);
    assert_eq!(v["quick"], true);
    assert_eq!(
        v["cold_threads"].as_f64(),
        Some(1000.0),
        "every cold thread cycled"
    );
    assert_eq!(
        v["cold_live_after"].as_f64(),
        Some(0.0),
        "no actor left live"
    );
    // The store's in-process `since` returns exactly the missed tail (not
    // a wire measurement; see the reconnect phase's doc comment).
    assert_eq!(
        v["reconnect_entries"].as_f64(),
        Some(5.0),
        "only the entries after last seen"
    );
    assert_eq!(v["reconnect_total"].as_f64(), Some(55.0));
    // The burst outlasts several sync windows: the syncer ran inside it,
    // yet almost no send shared a window's fsync.
    let in_burst = v["syncs_in_burst"].as_f64().unwrap();
    assert!(
        in_burst > 0.0,
        "{runtime}: the syncer never ran in the burst"
    );
    assert!(v["burst_windows"].as_f64().unwrap() >= 4.0);
    let syncs = v["syncs_on_send_path"].as_f64().unwrap();
    assert!(syncs < 0.05, "{runtime}: {syncs} syncs per send");
    assert_eq!(
        v["meta"]["measure_thread"], "bench-worker",
        "{runtime}: phases must measure from a worker, not the block_on thread"
    );
    assert!(v["startup_ms"].as_f64().unwrap() > 0.0);
    assert!(v["meta"]["mailbox"].as_u64().is_some());
}

#[test]
fn quick_ractor_writes_every_key() {
    check("ractor");
}

#[test]
fn quick_kameo_writes_every_key() {
    check("kameo");
}

#[test]
fn unknown_runtime_exits_2() {
    let run = Command::new(env!("CARGO_BIN_EXE_spike-bench"))
        .args(["--runtime", "actix", "--out", "x.json"])
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&run.stderr).contains("usage"));
}
