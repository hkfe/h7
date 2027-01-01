#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use h7_identity::Level;
use h7_kernel::store::BoxFuture;
use h7_kernel::{
    ActorFault, AddrPattern, Address, Behaviour, Body, Ctx, Envelope, Grant, Kernel, KernelConfig,
    Kind, Letter, SendError,
};
use h7_services_api::pb;
use h7_services_host::testing::TestEnv;
use h7_services_host::{HostClassify, HostConfig, Hosted, register};
use h7_svc_files::Files;
use h7_svc_threads::Threads;
use h7_warden::{Classify, WardenGate};
use prost::Message;
use tokio::sync::mpsc;

struct Inbox(mpsc::UnboundedSender<Letter>);

impl Behaviour for Inbox {
    fn start<'a>(&'a mut self, _: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        _: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        let _ = self.0.send(letter);
        Box::pin(async { Ok(()) })
    }
}

// Field order is drop order: the kernel (which holds the store) stops before
// the temp dir in `env` is removed.
struct World {
    kernel: Kernel,
    client: Address,
    inbox: mpsc::UnboundedReceiver<Letter>,
    env: TestEnv,
}

fn world() -> World {
    let env = TestEnv::new();
    let store = env.store();
    let files: Arc<dyn Hosted> = Arc::new(Files::default());
    let threads: Arc<dyn Hosted> = Arc::new(Threads::new(store.clone()).unwrap());
    let classify: Arc<dyn Classify<Body>> = Arc::new(
        HostClassify::new()
            .with(files.clone())
            .with(threads.clone()),
    );
    let gate: WardenGate<Body> = WardenGate::new(env.warden.clone(), classify);
    let kernel = Kernel::start(KernelConfig::new(
        Arc::new(store.logs().clone()),
        Arc::new(gate),
    ))
    .unwrap();
    let cfg = Arc::new(HostConfig::new(env.warden.clone(), Grant::None));
    register(&kernel, &env.node, files, cfg.clone()).unwrap();
    register(&kernel, &env.node, threads, cfg).unwrap();
    let (tx, inbox) = mpsc::unbounded_channel();
    let client = env.addr("client/tui");
    kernel.register(
        AddrPattern::exact(&client),
        Arc::new(move |_: &Address| Box::new(Inbox(tx.clone())) as Box<dyn Behaviour>),
    );
    World {
        kernel,
        client,
        inbox,
        env,
    }
}

/// Sends a call; the gate's refusal code, or the service's answer (Ok bytes / Err code).
async fn call(
    w: &mut World,
    key: &str,
    method: &str,
    args: Vec<u8>,
    grant: Grant,
) -> Result<Vec<u8>, String> {
    let c = pb::common::Call {
        target: Some(pb::common::call::Target::Method(method.into())),
        args,
    };
    let letter = Envelope::new(
        Kind::Call,
        w.client.clone(),
        w.env.addr(&format!("svc/{key}")),
        Body::wire(c.encode_to_vec()),
    )
    .with_grant(grant);
    match w.kernel.router().send(letter) {
        Err(SendError::Refused { code, .. }) => return Err(code.to_owned()),
        Err(other) => panic!("{other:?}"),
        Ok(_) => {}
    }
    let reply = tokio::time::timeout(Duration::from_secs(10), w.inbox.recv())
        .await
        .expect("no reply (refused by the gate's follow-up rule?)")
        .expect("inbox closed");
    let r = pb::common::Reply::decode(reply.payload.as_wire().unwrap().as_ref()).unwrap();
    match r.result.unwrap() {
        pb::common::reply::Result::Ok(b) => Ok(b),
        pb::common::reply::Result::Error(e) => Err(e.code),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_i1_caller_reads_inside_its_folder_and_nowhere_else() {
    let mut w = world();
    std::fs::write(w.env.root().join("a.txt"), "inside").unwrap();
    std::fs::write(w.env.dir.path().join("b.txt"), "outside").unwrap();
    let grant = w
        .env
        .grant(&w.env.limits(Level::I1, &["files:read"], false));
    let inside = pb::files::ReadTextRequest {
        path: "a.txt".into(),
    }
    .encode_to_vec();
    let bytes = call(&mut w, "files", "read_text", inside, grant.clone())
        .await
        .unwrap();
    let r = pb::files::ReadTextReply::decode(bytes.as_slice()).unwrap();
    assert_eq!(r.text, "inside");
    let outside = pb::files::ReadTextRequest {
        path: "../b.txt".into(),
    }
    .encode_to_vec();
    assert_eq!(
        call(&mut w, "files", "read_text", outside, grant)
            .await
            .unwrap_err(),
        "h7/path_outside_workspace",
        "the gate refuses before the service runs"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_gate_checks_the_schema_tool() {
    let mut w = world();
    let read_only_tools = w
        .env
        .grant(&w.env.limits(Level::I1, &["files:read"], false));
    let write = pb::files::WriteRequest {
        path: "c.txt".into(),
        content: b"x".to_vec(),
        create_dirs: false,
    }
    .encode_to_vec();
    assert_eq!(
        call(&mut w, "files", "write", write, read_only_tools)
            .await
            .unwrap_err(),
        "h7/tool_not_granted"
    );
    assert!(!w.env.root().join("c.txt").exists());
    assert_eq!(
        call(&mut w, "files", "read", vec![], Grant::None)
            .await
            .unwrap_err(),
        "h7/grant_missing"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn threads_list_through_the_router() {
    let mut w = world();
    let grant = w
        .env
        .grant(&w.env.limits(Level::I1, &["threads:read"], false));
    let args = pb::threads::ListRequest {
        prefix: None,
        limit: 10,
    }
    .encode_to_vec();
    let bytes = call(&mut w, "threads", "list", args, grant).await.unwrap();
    let r = pb::threads::ListReply::decode(bytes.as_slice()).unwrap();
    assert!(r.threads.is_empty());
}
