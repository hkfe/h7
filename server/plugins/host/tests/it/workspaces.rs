#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plugins in the person's workspaces (G6): every plugin reads them, and
//! writes only with the consent the person gave at install. A workspace
//! call carries a grant for the workspace that holds its folder.

use crate::support;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use h7_identity::{KeyKind, Keypair, TrustedIssuers, verify};
use h7_kernel::{Body, Envelope, Grant, Kind, Letter, WorkspaceRef};
use h7_plugins_host::catalog::Uses;
use h7_plugins_host::consent;
use h7_plugins_host::grant::GRANT_LIFETIME;
use h7_plugins_host::workspaces::{Consents, FOLDER_ARGS, WorkspaceGrants, folder_arg};
use h7_services_api::pb::common::{Call, Reply, call::Target, reply};
use h7_services_api::pb::plugin::{CommandRequest, InvokeReply, InvokeRequest};
use h7_services_api::registry::METHODS;
use h7_services_api::{pb, rt};
use prost::Message;
use support::{Check, OneWorkspace, addr, limits_of, start_opts, until};

const PROJ: &str = "ws://you/laptop/proj";

fn root() -> PathBuf {
    PathBuf::from(if cfg!(windows) { "C:\\proj" } else { "/proj" })
}

fn inside() -> String {
    root().join("src").display().to_string()
}

fn client_call(to: &str, method: &str, args: Vec<u8>) -> Letter {
    let call = Call {
        target: Some(Target::Method(method.into())),
        args,
    };
    Envelope::new(
        Kind::Call,
        "h7://you/laptop/client/tui".parse().unwrap(),
        addr(to),
        Body::wire(call.encode_to_vec()),
    )
}

fn command(name: &str, args: &str) -> Letter {
    let req = CommandRequest {
        name: name.into(),
        args: args.into(),
        thread: None,
        caller: None,
        request: None,
    };
    client_call("ws", "command", req.encode_to_vec())
}

/// What the plugin's `State()` export returns, read through
/// `plugin.invoke` from a client.
async fn state(fx: &support::Fx) -> Option<String> {
    let req = InvokeRequest {
        function: "State".into(),
        args: "[]".into(),
        depth: 0,
    };
    let mut letter = client_call("ws", "invoke", req.encode_to_vec());
    letter.from = support::PROBE.parse().unwrap();
    let id = letter.id;
    fx.kernel.router().send(letter).ok()?;
    for _ in 0..100 {
        let got = fx
            .replies
            .lock()
            .unwrap()
            .iter()
            .find(|(c, _)| *c == Some(id))
            .map(|(_, b)| b.clone());
        if let Some(b) = got {
            let Some(reply::Result::Ok(ok)) = Reply::decode(b.as_slice()).ok()?.result else {
                return None;
            };
            let json = InvokeReply::decode(ok.as_slice()).ok()?.result;
            return serde_json::from_str::<String>(&json).ok();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    None
}

/// Polls the plugin's state until it is `want`.
async fn state_is(fx: &support::Fx, want: &str) {
    let mut last = None;
    for _ in 0..100 {
        last = state(fx).await;
        if last.as_deref() == Some(want) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the plugin never said {want}; the last state was {last:?}");
}

fn start(write: bool) -> support::Fx {
    start_opts(
        &["ws"],
        Check::AllowAll,
        GRANT_LIFETIME,
        Arc::new(OneWorkspace(root())),
        write,
    )
}

#[test]
fn every_workspace_call_names_the_argument_that_holds_its_folder() {
    for m in METHODS {
        let listed = FOLDER_ARGS
            .iter()
            .any(|(s, n, _)| *s == m.service && *n == m.method);
        let needs = !matches!(m.requires.workspace, rt::Workspace::None);
        assert_eq!(listed, needs, "{}.{}", m.service, m.method);
    }
}

#[test]
fn the_folder_is_read_from_each_kind_of_request() {
    let git = pb::git::StatusRequest {
        folder: "/proj".into(),
    };
    let create = pb::threads::CreateRequest {
        title: Some("t".into()),
        backend: "claude".into(),
        model: None,
        cwd: "/proj/a".into(),
    };
    let write = pb::files::WriteRequest {
        path: "/proj/x".into(),
        content: vec![1, 2, 3],
        create_dirs: true,
    };
    let cases: [(&str, &str, Vec<u8>, Option<&str>); 5] = [
        ("git", "status", git.encode_to_vec(), Some("/proj")),
        ("threads", "create", create.encode_to_vec(), Some("/proj/a")),
        ("files", "write", write.encode_to_vec(), Some("/proj/x")),
        ("git", "status", Vec::new(), None),
        ("plugins", "list", git.encode_to_vec(), None),
    ];
    for (service, method, bytes, want) in cases {
        assert_eq!(
            folder_arg(service, method, &bytes).as_deref(),
            want,
            "{service}.{method}"
        );
    }
    // A cut request names nothing rather than a part of a folder.
    let cut = git.encode_to_vec();
    assert_eq!(folder_arg("git", "status", &cut[..cut.len() - 1]), None);
}

#[test]
fn a_workspace_grant_is_read_only_without_consent_and_renewed_at_half_life() {
    let key = Arc::new(Keypair::generate(KeyKind::Node).unwrap());
    let mut trusted = TrustedIssuers::new();
    trusted.trust(key.public());
    let proj: WorkspaceRef = PROJ.parse().unwrap();
    let life = Duration::from_secs(100);
    for write in [false, true] {
        let consents = if write {
            Consents::all()
        } else {
            Consents::default()
        };
        let grants = WorkspaceGrants::new(key.clone(), "you", Uses::default(), 3, life, consents);
        let Grant::Token(first) = grants.grant(&proj, 1_000).unwrap() else {
            panic!("no token")
        };
        let l = verify(&first, &trusted, 1_001).unwrap().effective;
        let ws = l.workspace.unwrap();
        assert_eq!(ws.handle, proj);
        assert_eq!(ws.read_only, !write);
        let Grant::Token(again) = grants.grant(&proj, 1_049).unwrap() else {
            panic!("no token")
        };
        assert_eq!(again, first, "kept before half its life");
        let Grant::Token(later) = grants.grant(&proj, 1_050).unwrap() else {
            panic!("no token")
        };
        assert_ne!(later, first, "minted again at half its life");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_call_carries_a_read_only_grant_for_the_workspace_that_holds_its_folder() {
    let fx = start(false);
    let seen = support::record_grants(
        &fx.kernel,
        "h7://you/laptop/svc/git",
        pb::git::StatusReply::default().encode_to_vec(),
    );
    fx.kernel.ensure(&addr("ws")).await.unwrap();
    fx.kernel
        .router()
        .send(command("status", &inside()))
        .unwrap();
    let (_, grant) = until("the call", || seen.lock().unwrap().first().cloned()).await;
    let ws = limits_of(&fx, &grant).workspace.expect("a workspace");
    assert_eq!(ws.handle.to_string(), PROJ);
    assert!(ws.read_only);
    state_is(&fx, "answered").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_outside_every_workspace_keeps_the_plugins_grant_with_no_workspace() {
    let fx = start(true);
    let seen = support::record_grants(
        &fx.kernel,
        "h7://you/laptop/svc/git",
        pb::git::StatusReply::default().encode_to_vec(),
    );
    fx.kernel.ensure(&addr("ws")).await.unwrap();
    let elsewhere = if cfg!(windows) { "D:\\other" } else { "/other" };
    fx.kernel
        .router()
        .send(command("status", elsewhere))
        .unwrap();
    let (_, grant) = until("the call", || seen.lock().unwrap().first().cloned()).await;
    assert!(limits_of(&fx, &grant).workspace.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn creating_a_thread_in_a_workspace_without_write_consent_is_refused() {
    // `threads:create` asks for consent: a plugin that may not be asked
    // is refused before the call leaves it.
    let fx = start(false);
    let seen = support::record_grants(&fx.kernel, "h7://you/laptop/svc/threads", Vec::new());
    fx.kernel.ensure(&addr("ws")).await.unwrap();
    fx.kernel
        .router()
        .send(command("create", &inside()))
        .unwrap();
    state_is(&fx, "failed h7/consent_needed").await;
    assert!(seen.lock().unwrap().is_empty(), "nothing left the plugin");
}

#[tokio::test(flavor = "multi_thread")]
async fn with_write_consent_a_new_thread_gets_a_writable_workspace_grant() {
    let fx = start(true);
    let reply = pb::threads::CreateReply {
        thread: "h7://you/laptop/thread/t1".into(),
    };
    let seen = support::record_grants(
        &fx.kernel,
        "h7://you/laptop/svc/threads",
        reply.encode_to_vec(),
    );
    fx.kernel.ensure(&addr("ws")).await.unwrap();
    fx.kernel
        .router()
        .send(command("create", &inside()))
        .unwrap();
    let (_, grant) = until("the call", || seen.lock().unwrap().first().cloned()).await;
    let ws = limits_of(&fx, &grant).workspace.expect("a workspace");
    assert!(!ws.read_only);
    state_is(&fx, "answered").await;
}

fn uses(tools: &[&str]) -> Uses {
    Uses {
        tools: tools.iter().map(|t| t.to_string()).collect(),
        ..Uses::default()
    }
}

#[test]
fn only_scopes_that_ask_for_consent_are_pending() {
    // `git:read` is basic: nothing to agree to.
    assert!(consent::scope("git:read").is_none());
    let uses = uses(&["git:read", "git:subscribe", "git:write"]);
    let mut c = Consents {
        may_ask: true,
        ..Consents::default()
    };
    let pending = c.pending(&uses);
    assert_eq!(pending.len(), 1);
    let (write, calls) = &pending[0];
    assert_eq!(write.tool(), "git:write");
    assert_eq!(calls.as_slice(), write.def.methods);
    c.allow(write);
    assert!(c.pending(&uses).is_empty());
}

#[test]
fn a_call_a_sensitive_scope_gained_since_the_yes_is_pending_alone() {
    // The lock agreed to `git:write` before this H7's schema gave it one
    // of its calls: only that call waits, the others keep going.
    let write = consent::scope("git:write").unwrap();
    assert!(write.def.sensitive && write.def.methods.len() > 1);
    let mut c = Consents::default();
    c.allow(&write);
    let (gained, kept) = (write.def.methods[0], write.def.methods[1]);
    c.scopes.get_mut("git:write").unwrap().remove(gained);
    assert!(!c.has(&write, gained));
    assert!(c.has(&write, kept));
    let pending = c.pending(&uses(&["git:read", "git:write"]));
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].1, [gained]);
}

#[test]
fn a_dev_plugin_may_not_write_run_or_fetch_and_is_never_asked() {
    let dev = Consents::dev();
    assert!(!dev.writes());
    assert!(!dev.may_ask);
    for tool in [
        "git:write",
        "git:remote",
        "files:write",
        "exec:run",
        "threads:create",
    ] {
        assert!(!dev.scopes.contains_key(tool), "{tool}");
    }
    let send = consent::scope("thread:send").unwrap();
    assert!(dev.has(&send, "thread.send"));
    assert!(Consents::all().writes());
}
