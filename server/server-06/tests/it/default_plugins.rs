#![allow(clippy::expect_used, clippy::unwrap_used)]

//! The official default plugins (`default = true` in plugins/registry.toml)
//! on a fresh 0.6 home: each one this H7 can start is installed and loads,
//! and each one it cannot start is held on purpose, with the reason, in
//! [`HELD`]. Porting a default to 0.6 removes its row; a default that stops
//! fitting fails here until it is ported back or listed.

use crate::support;

use h7_kernel::Address;
use h7_server_06::defaults::{EMBEDDED, held_why};
use h7_server_06::plugin_cmd::this_h7;
use h7_services_api::pb::common::{Reply, reply::Result as ReplyResult};
use h7_services_api::pb::plugin::{ExportsReply, ExportsRequest};
use h7_services_api::pb::plugins::{ListReply, ListRequest};
use prost::Message;
use support::paired_server;

/// The defaults H7 0.6 does not install yet, and why (the port inventory:
/// scratchpad notes plugin-port/inventory.md; the gaps are owner items).
const HELD: &[(&str, &str)] = &[
    (
        "agents",
        "the threads list, plan and agent cards are the clients' own on 0.6",
    ),
    (
        "approvals",
        "the thread approval gate does not read approval rules yet",
    ),
    (
        "autotitle",
        "needs thread events, thread rename and helper completions",
    ),
    (
        "backend",
        "the provider is part of the catalog selection on 0.6",
    ),
    (
        "chats",
        "rename, pin, fork and recent chats are core thread actions on 0.6",
    ),
    (
        "dispatch",
        "needs a workspace for plugins, helper completions and thread actions",
    ),
    ("fork", "fork is a core thread action on 0.6"),
    (
        "git",
        "needs a workspace for plugins; the branch segment is client-drawn",
    ),
    (
        "groups",
        "needs a workspace for plugins; grouping is in the clients' threads list",
    ),
    ("manager", "not ported yet"),
    (
        "models",
        "model, effort and mode are catalog Options on 0.6",
    ),
    ("motion", "animation timings are client-local on 0.6"),
    ("notifications", "not ported yet"),
    ("saver", "a full-window screen is client-local on 0.6"),
    ("status", "the status line is the clients' own on 0.6"),
    ("themes", "palettes are client-local on 0.6"),
    (
        "thinking",
        "needs transcript decorations, thread events and helper completions",
    ),
    ("usage", "not ported yet"),
    (
        "working",
        "its 0.5 code calls UI:SetWorkingWords; the 0.6 port is #1684",
    ),
    ("worktrees", "needs a workspace for plugins"),
];

fn held(name: &str) -> bool {
    HELD.iter().any(|(n, _)| *n == name)
}

#[test]
fn every_default_this_h7_cannot_start_is_held_on_purpose() {
    let h7 = this_h7();
    for d in EMBEDDED {
        let why = held_why(d, &h7);
        assert_eq!(
            !why.is_empty(),
            held(d.name),
            "default {}: this H7 {} it, but HELD {} it: {why:?}",
            d.name,
            if why.is_empty() {
                "starts"
            } else {
                "cannot start"
            },
            if held(d.name) {
                "lists"
            } else {
                "does not list"
            },
        );
    }
    // No row for a plugin that is not a default any more.
    for (name, _) in HELD {
        assert!(
            EMBEDDED.iter().any(|d| d.name == *name),
            "HELD lists {name}, which is not a default"
        );
    }
}

fn ok(reply: &Reply, what: &str) -> Vec<u8> {
    match &reply.result {
        Some(ReplyResult::Ok(bytes)) => bytes.clone(),
        other => panic!("{what} failed: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_home_installs_and_starts_every_default_that_is_not_held() {
    let (home, server, client) = paired_server(17).await;
    let wanted: Vec<&str> = EMBEDDED
        .iter()
        .map(|d| d.name)
        .filter(|n| !held(n))
        .collect();
    for name in &wanted {
        assert!(
            home.path()
                .join("plugins")
                .join(name)
                .join("plugin.toml")
                .is_file(),
            "default {name} was not installed"
        );
        // A call to the plugin is served once its code has loaded (a lazy
        // one wakes for it), so a reply proves it starts; a load that fails
        // answers h7/plugin_stopped.
        let at: Address = server.node.child("plugin", name).unwrap();
        let answer = client
            .call(&at, "exports", ExportsRequest {}.encode_to_vec())
            .await;
        let reply = Reply::decode(answer.payload.as_ref()).unwrap();
        ExportsReply::decode(ok(&reply, &format!("plugin.exports on {name}")).as_slice()).unwrap();
    }
    let plugins = server.node.child("svc", "plugins").unwrap();
    let answer = client
        .call(&plugins, "list", ListRequest {}.encode_to_vec())
        .await;
    let list = ListReply::decode(
        ok(
            &Reply::decode(answer.payload.as_ref()).unwrap(),
            "plugins.list",
        )
        .as_slice(),
    )
    .unwrap();
    for name in &wanted {
        let p = list
            .plugins
            .iter()
            .find(|p| p.name == *name)
            .unwrap_or_else(|| panic!("plugins.list has no {name}: {list:?}"));
        assert_eq!(p.status, "running", "{p:?}");
        assert_eq!(p.restarts, 0, "{p:?}");
        assert!(p.code.is_empty(), "{p:?}");
    }
    // A held default is never written to the home.
    for (name, _) in HELD {
        assert!(
            !home.path().join("plugins").join(name).exists(),
            "held default {name} was installed"
        );
    }
    server.stop().await;
}
