#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use h7_protocol::plugin::PluginState;
use h7_server::plugins::PluginHost;
use support::Harness;

#[tokio::test]
async fn a_plugin_runs_a_program_and_reads_its_output() {
    let h = Harness::start(&["process-echo"]).await;
    let s = h.session().await;
    h.run_command(&s, "gitver", "").await.unwrap();
    let notice = h.wait_notice(&s, |n| n.contains("git version")).await;
    assert!(notice.ends_with("(exit 0)"), "{notice}");
    h.finish().await;
}

#[tokio::test]
async fn failing_output_callbacks_count_as_faults() {
    let h = Harness::start(&["process-echo"]).await;
    let s = h.session().await;
    for _ in 0..5 {
        // The fifth fault stops the plugin, possibly in the middle of the command.
        let _ = h.run_command(&s, "gitfault", "").await;
    }
    let detail = h
        .until("process-echo to fail", || {
            PluginHost::list(&*h.manager)
                .into_iter()
                .find(|p| p.name == "process-echo" && p.state == PluginState::Failed)
                .and_then(|p| p.detail)
        })
        .await;
    assert!(detail.contains("callback failed on purpose"), "{detail}");
    h.finish().await;
}
