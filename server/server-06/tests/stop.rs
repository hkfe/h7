#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_commands::service::Stopper;
use h7_gateway::kinds::node_types;
use h7_kernel::Address;
use h7_server_06::stop::{ServerStopper, StopSwitch};
use h7_statetree::Value;
use h7_statetree::derive::Derivers;
use h7_statetree::replicator::{Replicator, ReplicatorConfig};
use h7_statetree::testing::fake_entry_source;
use h7_statetree::tree::StateTree;

fn node() -> Address {
    "h7://you/laptop".parse().unwrap()
}

/// `stop` with `if_idle` (`h7 stop --when-idle`) waits for the threads
/// that run a turn or wait for an answer, and only for those: an idle or
/// failed thread, and an agent below a thread, keep nothing running.
#[test]
fn busy_names_the_threads_that_run_a_turn_or_wait() {
    let mut tree = StateTree::new(node_types().unwrap());
    let threads = [
        ("a", "running", Some("Fix the build")),
        ("b", "waiting", None),
        ("c", "idle", Some("Done")),
        ("d", "failed", None),
    ];
    for (id, status, title) in threads {
        let t = node().child("thread", id).unwrap();
        tree.set(&t, "status", Value::Str(status.into()), None)
            .unwrap();
        if let Some(title) = title {
            tree.set(&t, "title", Value::Str(title.into()), None)
                .unwrap();
        }
    }
    let agent = node()
        .child("thread", "c")
        .unwrap()
        .child("agent", "x")
        .unwrap();
    tree.set(&agent, "status", Value::Str("running".into()), None)
        .unwrap();
    let replicator = Replicator::from_tree(
        tree,
        Derivers::new(),
        fake_entry_source(),
        ReplicatorConfig::default(),
    );
    let stopper = ServerStopper::new(StopSwitch::new(), replicator, &node());
    assert_eq!(
        stopper.busy(),
        [
            "Fix the build: a turn is running".to_string(),
            format!(
                "{}: waits for an answer",
                node().child("thread", "b").unwrap()
            ),
        ]
    );
}

/// A stop flips the switch, and `wait` sees a stop asked before it began.
#[tokio::test]
async fn a_stop_flips_the_switch_serve_waits_on() {
    let switch = StopSwitch::new();
    let replicator = Replicator::from_tree(
        StateTree::new(node_types().unwrap()),
        Derivers::new(),
        fake_entry_source(),
        ReplicatorConfig::default(),
    );
    let stopper = ServerStopper::new(switch.clone(), replicator, &node());
    assert!(stopper.busy().is_empty());
    assert!(!switch.requested());
    stopper.stop();
    assert!(switch.requested());
    switch.wait().await;
}
