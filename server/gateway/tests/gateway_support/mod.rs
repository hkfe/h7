//! The gateway's wiring for end-to-end tests: a Warden, a replicator over a
//! log (memory or a real `LogStore`), a WireNode on one transport with
//! Task 19's admission, and a Gateway. `ToGateway` and `ToClients` are the
//! shape the server binary's adapters take (Plan 8, "Notes for other plans").
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use h7_gateway::admit::{ClientAdmission, Paired};
use h7_gateway::codec::{self, GatewayClassify, encode};
use h7_gateway::gateway::{Gateway, GatewayDeps};
use h7_gateway::grants::{ClientGrants, gateway_limits};
use h7_gateway::kinds::{TreeKinds, node_types};
use h7_gateway::link::{ClientLink, LinkError, ServerLink};
use h7_gateway::remotes::RemoteServices;
use h7_gateway::{GatewayConfig, GatewayError};
use h7_identity::{KeyKind, Keypair, Level, Tools};
use h7_kernel::{Address, Envelope, Kind, LogEntry};
use h7_statetree::derive::{DeriveError, Deriver, Derivers, Tx, child};
use h7_statetree::replicator::{Replicator, ReplicatorConfig, TracingNotices};
use h7_statetree::source::{EntrySource, MemSource};
use h7_store::log::{LogOptions, LogStore, NewEntry};
use h7_warden::{Origin, Warden};
use h7_wire::inbox::{Deliver, Refused};
use h7_wire::{NodeConfig, Peer, PeerKind, Transport, WireError, WireNode};

#[path = "../warden_support/mod.rs"]
mod warden_support;
pub use warden_support::*;

pub const NODE: &str = "h7://you/desk";
pub const GW: &str = "h7://you/desk/gateway/main";
pub const ME: &str = "h7://you/desk/client/tui-1";
pub const T1: &str = "h7://you/desk/thread/1";

/// The paired client's key seed. Not `[7; 32]`: `warden()` makes the node
/// key from that seed, and one key would then be both issuer and client.
pub const CLIENT_SEED: [u8; 32] = [9; 32];

/// agent: the payload is an agent id. usage: 8 bytes LE tokens. Prompts
/// open from real `tree.prompt_open` entries (TreeKinds).
pub struct Swarm;
impl Deriver for Swarm {
    fn kinds(&self) -> &'static [&'static str] {
        &["agent", "usage"]
    }
    fn rules(&self) -> u32 {
        1
    }
    fn derive(&self, t: &Address, e: &LogEntry, tx: &mut Tx<'_>) -> Result<(), DeriveError> {
        if e.kind == "agent" {
            tx.set(
                &child(t, "agent", &String::from_utf8_lossy(&e.payload))?,
                "status",
                "running",
            );
        } else {
            let n: [u8; 8] = e.payload[..].try_into().map_err(|_| DeriveError::Payload {
                kind: e.kind.clone(),
                why: "8".into(),
            })?;
            tx.add(t, "tokens", i64::from_le_bytes(n));
        }
        Ok(())
    }
}

/// The server binary's wire adapter, in small: stamp, Warden, gateway. A
/// refusal is answered with its code (review I16): a `reply` for a call, a
/// `stream_close` for a stream_open. That answer is the Warden's own
/// verdict, so it goes to the client link directly.
pub struct ToGateway {
    pub gw: OnceLock<(Gateway, GatewayClassify)>,
    pub warden: Arc<Warden>,
    pub grants: Arc<ClientGrants>,
    pub clients: Arc<ToClients>,
}

impl ToGateway {
    fn refuse(&self, env: &Envelope, err: &GatewayError) {
        let (kind, payload) = match env.kind {
            Kind::Call => (Kind::Reply, encode(&codec::reply(Err(err)))),
            Kind::StreamOpen => (Kind::StreamClose, encode(&codec::close(Some(err)))),
            // A refused chunk or cancel has nothing to answer.
            _ => return,
        };
        let answer =
            Envelope::new(kind, env.to.clone(), env.from.clone(), payload).caused_by(env.id);
        // A lost refusal would only show as a client timeout: say so.
        if let Err(e) = self.clients.send(answer) {
            eprintln!(
                "gateway_support: refusal {err} to {} not sent: {e:?}",
                env.from
            );
        }
    }
}

impl Deliver for ToGateway {
    fn try_deliver(&self, env: Envelope) -> Result<(), Refused> {
        let Some((gw, classify)) = self.gw.get() else {
            return Err(Refused {
                env,
                retry_after: Duration::from_millis(5),
            });
        };
        let keep = env.clone();
        let stamped = match self.grants.stamp(env, NOW_MS) {
            Ok(e) => e,
            Err(e) => {
                self.refuse(&keep, &e);
                return Ok(());
            }
        };
        let checked = match self
            .warden
            .check_envelope(stamped, Origin::Local, classify, NOW_MS)
        {
            Ok(c) => c,
            Err(r) => {
                self.refuse(
                    &keep,
                    &GatewayError::Refused {
                        code: r.code(),
                        message: r.to_string(),
                    },
                );
                return Ok(());
            }
        };
        match gw.deliver(checked) {
            Err(GatewayError::Busy { retry_after }) => Err(Refused {
                env: keep,
                retry_after,
            }),
            Err(e) => {
                self.refuse(&keep, &e);
                Ok(())
            }
            Ok(()) => Ok(()),
        }
    }
}

/// The server's `ClientLink` over `WireNode::send`. With `flaky = n`, every
/// n-th send answers busy before it reaches the wire.
pub struct ToClients {
    pub node: OnceLock<WireNode>,
    pub flaky: u64,
    pub sends: AtomicU64,
}

impl ClientLink for ToClients {
    fn send(&self, env: Envelope) -> Result<(), LinkError> {
        let n = self.sends.fetch_add(1, Ordering::Relaxed);
        if self.flaky > 0 && n.is_multiple_of(self.flaky) {
            return Err(LinkError::Busy(Duration::from_millis(2)));
        }
        let Some(node) = self.node.get() else {
            return Err(LinkError::Down);
        };
        node.send(env).map_err(|e| match e {
            WireError::Busy { retry_after } => LinkError::Busy(retry_after),
            // The route appears a moment after the handshake.
            WireError::NoRoute { .. } => LinkError::Busy(Duration::from_millis(5)),
            _ => LinkError::Down,
        })
    }
}

/// The server side of the gateway: keeps what the gateway sends it (the
/// prompt desk's `prompt.reply` calls among them).
#[derive(Default)]
pub struct NoServer(pub Mutex<Vec<Envelope>>);
impl ServerLink for NoServer {
    fn send(&self, env: Envelope) -> Result<(), LinkError> {
        self.0.lock().unwrap().push(env);
        Ok(())
    }
}

impl NoServer {
    /// The calls sent to `to`.
    pub fn calls_to(&self, to: &Address) -> usize {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.kind == Kind::Call && &e.to == to)
            .count()
    }
}

/// Where a test appends: the fake entry source, or the real store in a
/// temp folder.
pub enum Log {
    Mem(Arc<MemSource>),
    Store(LogStore, tempfile::TempDir),
}

impl Log {
    pub async fn append(&self, t: &Address, kind: &str, payload: Vec<u8>) {
        match self {
            Log::Mem(m) => {
                m.append(t, kind, payload, NOW_MS);
            }
            Log::Store(s, _) => {
                s.append(t, NewEntry::new(t.clone(), kind, payload))
                    .await
                    .unwrap();
            }
        }
    }

    pub fn source(&self) -> Arc<dyn EntrySource> {
        match self {
            Log::Mem(m) => m.clone(),
            Log::Store(s, _) => Arc::new(s.clone()),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Opts {
    /// Every n-th send to a client answers busy (0: never).
    pub flaky: u64,
    /// A real `LogStore` in a temp folder instead of `MemSource`.
    pub real_store: bool,
}

/// A served gateway: what a client test needs to drive it.
pub struct Served {
    pub endpoint: String,
    pub transport: Arc<dyn Transport>,
    pub client_key: Arc<Keypair>,
    pub home: tempfile::TempDir,
    /// Keeps the Warden's keyring (its temp home) alive.
    pub w: W,
    pub log: Log,
    pub rep: Replicator,
    pub gw: Gateway,
    pub clients: Arc<ToClients>,
    pub server: Arc<NoServer>,
}

pub async fn serve(transport: Arc<dyn Transport>, listen: &str) -> Served {
    serve_with(transport, listen, Opts::default()).await
}

/// Wires Warden, replicator, WireNode (on `transport`, listening at
/// `listen`) and Gateway. The paired client's seed is written to
/// `<home>/identity/client/tui-1.key`, where the TS client reads it.
pub async fn serve_with(transport: Arc<dyn Transport>, listen: &str, opts: Opts) -> Served {
    let w = warden();
    let log = if opts.real_store {
        let dir = tempfile::tempdir().unwrap();
        let o = LogOptions {
            sync_window: Duration::from_millis(5),
            max_tail_bytes: 4 << 20,
            checkpoint_every: 64,
        };
        Log::Store(LogStore::open(dir.path(), o).unwrap(), dir)
    } else {
        Log::Mem(MemSource::new())
    };
    let mut d = Derivers::new();
    d.add(Arc::new(TreeKinds));
    d.add(Arc::new(Swarm));
    let rep = Replicator::new(
        node_types().unwrap(),
        d,
        log.source(),
        ReplicatorConfig::default(),
    );
    rep.spawn();

    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join("identity/client")).unwrap();
    std::fs::write(home.path().join("identity/client/tui-1.key"), CLIENT_SEED).unwrap();
    let client_key = Arc::new(Keypair::from_seed(KeyKind::Client, &CLIENT_SEED));

    // One paired client key; any other key fails the handshake (Task 19).
    let paired = Paired {
        name: "tui-1".into(),
        key: client_key.public(),
        tools: Tools::All,
        isolation: Level::I1,
    };
    let admission = Arc::new(ClientAdmission::new(vec![paired], vec![]));
    let grants = Arc::new(grants(&w, Tools::All));
    admission.install_templates(&grants, OWNER, &a(NODE));
    let to_clients = Arc::new(ToClients {
        node: OnceLock::new(),
        flaky: opts.flaky,
        sends: AtomicU64::new(0),
    });
    let to_gw = Arc::new(ToGateway {
        gw: OnceLock::new(),
        warden: w.warden.clone(),
        grants: grants.clone(),
        clients: to_clients.clone(),
    });
    let key = Arc::new(Keypair::generate(KeyKind::Node).unwrap());
    // The server binary's admit for client peers (Task 19); node peers
    // would go to Warden::admit_peer.
    let adm = admission.clone();
    let mut cfg = NodeConfig::new(
        a(NODE),
        key,
        Arc::new(move |p: &Peer| adm.admit(&p.addr, &p.key)),
    );
    // A client's link went down: end its session, so its next attach (on
    // a new connection) starts a fresh one.
    let gone: Arc<OnceLock<Gateway>> = Arc::new(OnceLock::new());
    let g = gone.clone();
    cfg.on_link_down = Some(Arc::new(move |p: &Peer| {
        if let (PeerKind::Client, Some(gw)) = (p.kind, g.get()) {
            gw.client_gone(&p.addr);
        }
    }));
    let node = WireNode::new(cfg, to_gw.clone());
    node.add_transport(transport.clone());
    let endpoint = node.listen(listen).await.unwrap();
    let _ = to_clients.node.set(node);
    let server = Arc::new(NoServer::default());
    let gw = Gateway::new(GatewayDeps {
        config: GatewayConfig::new(&a(NODE)).unwrap(),
        replicator: rep.clone(),
        source: log.source(),
        warden: w.warden.clone(),
        clients: to_clients.clone(),
        server: server.clone(),
        grants,
        own_grant: Arc::new(ClientGrants::new(
            w.node_key.clone(),
            gateway_limits(OWNER),
            Duration::from_secs(3600),
        )),
        services: RemoteServices::new(),
        notices: Arc::new(TracingNotices),
        clock: Arc::new(|| NOW_MS),
    })
    .unwrap();
    gw.spawn();
    let _ = to_gw.gw.set((gw.clone(), gw.classify()));
    let _ = gone.set(gw.clone());
    Served {
        endpoint,
        transport,
        client_key,
        home,
        w,
        log,
        rep,
        gw,
        clients: to_clients,
        server,
    }
}
