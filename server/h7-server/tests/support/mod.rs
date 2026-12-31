//! A paired test client over the pipe, shared by the end-to-end tests
//! (Tasks 13 and 15 reuse it: keep `Client::{connect, send, first, attach,
//! call}`, `endpoint` and `paired_server` stable).
#![allow(clippy::expect_used, clippy::unwrap_used, dead_code)]

pub mod engines;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use h7_gateway::codec::encode;
use h7_identity::{KeyKind, Keypair};
use h7_kernel::{Address, Envelope, Kind, MsgId};
use h7_server::boot::boot;
use h7_server::pair::{Pairing, pair};
use h7_server::serve::Server;
use h7_services_api::pb::common::{Call, call::Target};
use h7_services_api::pb::gateway::AttachRequest;
use h7_wire::handshake::{LocalHello, dial_handshake};
use h7_wire::link::{LinkCtx, LinkState, run_link};
use h7_wire::testing::Collect;
use h7_wire::transport::pipe::PipeTransport;
use h7_wire::transport::split_endpoint;
use h7_wire::{Transport, WireConfig};
use prost::Message;
use tokio::sync::mpsc;

/// How long `first` waits for an answer (R7: a cold devbox).
const ANSWER_POLLS: usize = 3000;

/// The socket goes in `<dir>/run`, which the pipe transport makes 0700:
/// a tempdir itself is 0755 on Linux and the transport refuses it.
pub fn endpoint(dir: &Path) -> String {
    if cfg!(windows) {
        format!("pipe:h7-06-test-{}", MsgId::generate())
    } else {
        format!("pipe:{}", dir.join("run").join("t.sock").display())
    }
}

pub struct Client {
    pub me: Address,
    to_server: mpsc::Sender<Envelope>,
    got: Arc<Collect>,
}

impl Client {
    pub async fn connect(
        endpoint: &str,
        me: Address,
        key: Keypair,
    ) -> Result<Client, h7_wire::WireError> {
        let target = split_endpoint(endpoint)?.1.to_string();
        let mut conn = PipeTransport::new(WireConfig::default().max_frame)
            .dial(&target)
            .await?;
        let peer = dial_handshake(
            &mut conn,
            &LocalHello::client(me.clone(), Arc::new(key)),
            Duration::from_secs(5),
        )
        .await?;
        let got = Collect::new();
        let (to_server, mut submit) = mpsc::channel(256);
        let (g2, ctx) = (got.clone(), LinkCtx::new(me.clone(), peer));
        tokio::spawn(async move {
            let cfg = WireConfig::default();
            let mut state = LinkState::new(&cfg);
            run_link(&mut conn, &mut state, &mut submit, &*g2, &cfg, &ctx).await
        });
        Ok(Client { me, to_server, got })
    }

    pub async fn send(&self, kind: Kind, to: &Address, method: &str, args: Vec<u8>) -> MsgId {
        self.send_to(kind, to, Target::Method(method.into()), args)
            .await
    }

    async fn send_to(&self, kind: Kind, to: &Address, target: Target, args: Vec<u8>) -> MsgId {
        let call = Call {
            target: Some(target),
            args,
        };
        let env = Envelope::new(kind, self.me.clone(), to.clone(), encode(&call));
        let id = env.id;
        self.to_server.send(env).await.unwrap();
        id
    }

    /// The first envelope the server sent in answer to `cause` (any kind).
    pub async fn first(&self, cause: MsgId) -> Envelope {
        for _ in 0..ANSWER_POLLS {
            if let Some(e) = self
                .got
                .snapshot()
                .into_iter()
                .find(|e| e.cause == Some(cause))
            {
                return e;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no answer to {cause}");
    }

    /// Every envelope the server has sent so far in answer to `cause`.
    pub fn answers(&self, cause: MsgId) -> Vec<Envelope> {
        self.got
            .snapshot()
            .into_iter()
            .filter(|e| e.cause == Some(cause))
            .collect()
    }

    /// Attaches, and waits until the gateway has answered the attach: until
    /// then the gateway knows no session for this client, and replies routed
    /// to it would be dropped.
    pub async fn attach(&self, gateway: &Address) {
        let req = AttachRequest {
            name: "tui".into(),
            client_version: "0.6.0".into(),
        }
        .encode_to_vec();
        let id = self.send(Kind::StreamOpen, gateway, "attach", req).await;
        let first = self.first(id).await;
        // 1A names the chunk kind `StreamChunk` (the plan's `Kind::Chunk`).
        assert_eq!(
            first.kind,
            Kind::StreamChunk,
            "the attach was not accepted: {first:?}"
        );
    }

    /// One call and its reply.
    pub async fn call(&self, to: &Address, method: &str, args: Vec<u8>) -> Envelope {
        let id = self.send(Kind::Call, to, method, args).await;
        let answer = self.first(id).await;
        assert_eq!(answer.kind, Kind::Reply, "{answer:?}");
        answer
    }

    /// One remote (`gateway.answer_prompt`) called on the gateway, and its reply.
    pub async fn remote(&self, gateway: &Address, name: &str, args: Vec<u8>) -> Envelope {
        let target = Target::Remote(name.into());
        let id = self.send_to(Kind::Call, gateway, target, args).await;
        let answer = self.first(id).await;
        assert_eq!(answer.kind, Kind::Reply, "{answer:?}");
        answer
    }
}

/// A home with one client paired at the defaults (`*`, I1), a running server,
/// and that client linked and attached.
pub async fn paired_server(seed: u8) -> (tempfile::TempDir, Server, Client) {
    paired_server_with(seed, None).await
}

/// Like [`paired_server`], with the client paired with `tools` (`pair --tools`).
pub async fn paired_server_with(
    seed: u8,
    tools: Option<&str>,
) -> (tempfile::TempDir, Server, Client) {
    paired_server_installing(seed, tools, &[]).await
}

/// Like [`paired_server_with`], with the server installing `defaults` at
/// its start, as a real one installs `defaults::EMBEDDED`.
pub async fn paired_server_installing(
    seed: u8,
    tools: Option<&str>,
    defaults: &'static [h7_server::defaults::Embedded],
) -> (tempfile::TempDir, Server, Client) {
    paired_server_in(tempfile::tempdir().unwrap(), seed, tools, defaults).await
}

/// Like [`paired_server_installing`], over `home`, which a test may fill
/// first (a `config.toml`, a dev plugin folder).
pub async fn paired_server_in(
    home: tempfile::TempDir,
    seed: u8,
    tools: Option<&str>,
    defaults: &'static [h7_server::defaults::Embedded],
) -> (tempfile::TempDir, Server, Client) {
    let key = Keypair::from_seed(KeyKind::Client, &[seed; 32]);
    pair(
        home.path(),
        &Pairing::new("tui-1", &key.public().to_hex(), tools, None).unwrap(),
    )
    .unwrap();
    let mut booted = boot(home.path(), false).unwrap();
    // The tests' plugins are their own: no default plugins unless asked.
    booted.default_plugins = defaults;
    start_paired(home, booted, key).await
}

/// A home with the local owner's window paired as the TUI pairs it (every
/// tool, I0) and a server whose threads run on `engines` (fakes: no CLI
/// starts), that window linked and attached.
pub async fn paired_server_on(
    seed: u8,
    engines: Vec<Arc<dyn h7_threads::host::EngineFactory>>,
) -> (tempfile::TempDir, Server, Client) {
    let home = tempfile::tempdir().unwrap();
    let key = Keypair::from_seed(KeyKind::Client, &[seed; 32]);
    let pairing = Pairing::new(
        "tui-1",
        &key.public().to_hex(),
        Some("*,logs:read,server:stop,accounts:use"),
        Some("I0"),
    )
    .unwrap();
    pair(home.path(), &pairing).unwrap();
    let mut booted = boot(home.path(), false).unwrap();
    booted.default_plugins = &[];
    booted.engines = Some(engines);
    start_paired(home, booted, key).await
}

async fn start_paired(
    home: tempfile::TempDir,
    booted: h7_server::boot::Booted,
    key: Keypair,
) -> (tempfile::TempDir, Server, Client) {
    let server = Server::start(booted, vec![endpoint(home.path())])
        .await
        .unwrap();
    let node = server.node.clone();
    let client = Client::connect(
        &server.endpoints[0],
        node.child("client", "tui-1").unwrap(),
        key,
    )
    .await
    .unwrap();
    client.attach(&node.child("gateway", "main").unwrap()).await;
    (home, server, client)
}
