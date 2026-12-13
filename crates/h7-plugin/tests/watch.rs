#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::{Duration, Instant};

use support::Harness;

#[tokio::test]
async fn a_plugin_watches_a_folder_from_its_load() {
    let h = Harness::start(&["watch-inbox"]).await;
    let s = h.session().await;
    // FSEvents reports a moment after the watch starts.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let dir = h7_protocol::paths::plugins_dir().join("watch-inbox");
    std::fs::write(dir.join("hello.txt"), "hi").unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        h.run_command(&s, "inbox", "").await.unwrap();
        let last = h.wait_notice(&s, |n| n.starts_with("seen:")).await;
        if last.contains("hello.txt") {
            // macOS may report a fresh file as modified when its flags were merged.
            assert!(
                last.contains("created hello.txt") || last.contains("modified hello.txt"),
                "{last}"
            );
            break;
        }
        assert!(Instant::now() < deadline, "no event: {last}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    h.finish().await;
}
