//! A server that has listed commands for hundreds of folders keeps up
//! with window churn: the plugin thread's work after each job must not
//! grow with every folder that ever asked for `commands.list`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server};

/// Folders that ask for their commands before the churn.
const FOLDERS: usize = 400;
/// Windows that connect and leave, each a join and a leave job.
const WINDOWS: usize = 4000;
/// Clients doing it at once.
const WORKERS: usize = 6;

/// A window: the plugins hear each one join and leave.
fn window() -> Value {
    json!({"kind":"qa","name":"h7-qa","version":"0.5.0",
           "instance":"0123456789abcdef",
           "caps":["view","ui.keys"],
           "view":{"components":["Text","Row","Column","List","Table"],
                   "surfaces":["segment","float","decoration"]}})
}

async fn churn(endpoint: PathBuf, windows: usize) {
    for _ in 0..windows {
        let mut client = Client::connect(&endpoint).await;
        let hello = client.hello_v8(window()).await.unwrap();
        let conn = hello["conn"].clone();
        let size = json!({"type":"view.size","window":conn,"columns":120,"rows":40});
        client.request(size).await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_listed_folders_do_not_stall_the_plugin_thread() {
    let server = Server::start();
    let mut client = server.client().await;
    let root = server.temp.path().join("folders");
    // The plugins have loaded: the first list answers.
    let first = root.join("0");
    std::fs::create_dir_all(&first).unwrap();
    let request = json!({"type":"commands.list","cwd":first});
    client.request(request).await.unwrap();
    for n in 1..FOLDERS {
        let dir = root.join(n.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        let request = json!({"type":"commands.list","cwd":dir});
        client.request(request).await.unwrap();
    }
    let started = Instant::now();
    let mut burst = tokio::task::JoinSet::new();
    for _ in 0..WORKERS {
        burst.spawn(churn(server.endpoint.clone(), WINDOWS / WORKERS));
    }
    while let Some(done) = burst.join_next().await {
        done.unwrap();
    }
    let churned = started.elapsed();
    // Each window's join and leave are queued for the plugin thread by
    // now. The list waits behind them, and gets `busy` if they take
    // longer than the server's 5 s wait.
    let asked = Instant::now();
    let request = json!({"type":"commands.list","cwd":first});
    let listed = client.request(request).await;
    let took = asked.elapsed();
    assert!(
        listed.is_ok(),
        "commands.list after {WINDOWS} windows in {churned:?} with {FOLDERS} folders \
         listed: {listed:?} in {took:?}"
    );
    assert!(took < Duration::from_secs(5), "{took:?}");
}
