//! `h7 debug`'s tap, as the `debug` service at `<node>/svc/debug`: a live,
//! read-only view of what the server does. Each `debug.tap` stream gets
//! every envelope in and out of the client links, clients linking and
//! leaving, and, when asked, the lines `server.log` gets. `debug.clients`
//! lists the clients linked now, `debug.state` the server too. All need
//! `debug:tap`, a named-only tool (`*` does not cover it) that no plugin
//! is ever granted. Each link a client makes gets a number, from 1.
//!
//! A tap that names `backend` also gets each line a backend process reads
//! or prints (`h7_backend_runtime::io_tap`), and one that names `plugin`
//! each plugin entry with its time and outcome
//! (`h7_plugins_runtime::entry_tap`) and each letter a plugin sends or gets
//! through the kernel router, with the refusal when it was refused
//! (`h7_kernel::router::set_route_tap`; contract spec 8.5). Each of those
//! taps is set only while a reader that named it reads: one per process.
//! The plugin taps count their readers across the process, not per hub, so
//! where more than one server runs in a process (tests/it) one that stops
//! does not silence the rest; they feed one hub at a time, the newest
//! whose readers still read. A tap that names `hook` gets each hook chain
//! that ran (`h7_plugins_host::hooks::set_chain_tap`; plugin API v3 8.3):
//! its point, time and each plugin's verdict. Its readers are counted
//! across the process too, and each chain goes to every hub one reads.
//!
//! The replay ring ([`crate::debug_ring`]) reads the hub too, from start
//! to stop, as a stream that names `plugin` would: it keeps the records of
//! the last ten minutes for `debug.since` (`h7 debug --since 5m`) and
//! `h7 bug`. Its records are rendered as a tap renders them, so they are
//! redacted before they are kept. It keeps no backend line and no log line.
//!
//! Nothing is built while neither a tap nor the ring reads: the wire's
//! hooks return at once. An envelope prints as `wire dump` prints it, so
//! grant tokens, the payloads that carry a grant and the args of a vault
//! call never leave the server; a body is cut to [`MAX_BODY`]. A gateway
//! stream item is typed from what it carries, so a stream opened before the
//! tap still reads, and it names its stream (`stream`: what the client
//! opened and on what, from the gateway's [`StreamBook`]). A state-tree
//! batch also gets a `tree` key, its changes by address with each property
//! by name and a message or enum property read through the schema (see
//! [`tree_view_typed`]); a log page gets a `log` key, each entry's seq,
//! kind and cause (the request it came from, which `h7 debug --cause`
//! follows). A field the schema marks secret prints as `[secret]`. The stream
//! chunks the debug service sends are never recorded (else each record
//! sent to a tap would be a record for it or another tap, without end); a
//! stream leaves out its own link unless asked (`include_self`), and ends
//! when that link goes down.

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use h7_backend_runtime::io_tap::{self, IoLine, IoStream};
use h7_errors::codes;
use h7_gateway::gateway::{OpenStream, StreamBook};
use h7_gateway::kinds::node_types;
use h7_kernel::router::{self as route, RouteSeen, RouteTap};
use h7_kernel::store::BoxFuture;
use h7_kernel::{AddrPattern, Address, Body, Envelope, Kernel, Kind, Letter, LogEntry, SendError};
use h7_plugins_host::hooks::{self as hook_tap, ChainRun};
use h7_plugins_runtime::entry_tap::{self, EntryRun};
use h7_services_api::debug::{self, DebugService};
use h7_services_api::errors::DebugError;
use h7_services_api::json::Json;
use h7_services_api::pb::debug as d;
use h7_services_api::{pb, registry, rt};
use h7_services_host::{CallCtx, HostConfig, Hosted, now_ms, register};
use h7_statetree::schema::NodeTypes;
use h7_warden::Classify;
use h7_wire::link::TapDir;
use h7_wire::{LinkUpFn, Peer, PeerKind, PeerTap, WireNode};
use prost::Message;
use tokio::sync::broadcast::{self, error::RecvError};

use super::services::{HostedClassify, service_grant};
use super::{System, SystemCtx};
use crate::boot::Booted;
use crate::debug_ring::Ring;
use crate::error::ServerError;
use crate::node::Core;
use crate::wiredump::{DumpOptions, Dumper, server_event, service_of};

/// Records waiting for the slowest reader; past this it gets a `lost` record.
pub const CAPACITY: usize = 4096;
/// The most a record's body takes.
pub const MAX_BODY: usize = 32 * 1024;
/// A string in a body longer than this is cut first when the body is too big.
const LONG: usize = 1024;
/// How often a stream that asked for the log looks for new lines.
const LOG_EVERY: Duration = Duration::from_millis(250);
/// The most of `server.log` one look reads.
const LOG_READ: u64 = 256 * 1024;
const LOG_FILE: &str = "server.log";

/// What happened on the wire.
pub enum Event {
    Envelope {
        dir: TapDir,
        peer: Address,
        link: u64,
        env: Box<Envelope>,
    },
    Link(Address, u64),
    Unlink(Address, u64),
    /// A line a backend process read or printed.
    Backend {
        pid: Option<u32>,
        program: String,
        stream: IoStream,
        line: String,
    },
    /// A plugin entry ran.
    Plugin(Box<PluginEntry>),
    /// A letter a plugin sent or got through the kernel router.
    Route(Box<Routed>),
    /// A hook chain ran: its point and its JSON body.
    Hook {
        point: String,
        body: String,
    },
}

/// A letter to or from a plugin, as the router saw it.
pub struct Routed {
    /// The plugin's address.
    pub plugin: Address,
    /// The plugin sent it; else it went to the plugin.
    pub sent: bool,
    pub env: Envelope,
    /// The code and message it was refused with; `None` when it went.
    pub refused: Option<(String, String)>,
}

/// The opt-in kind of backend lines.
pub const BACKEND: &str = "backend";
/// The opt-in kind of plugin entries. A stream that names it also gets
/// the plugins' letters, as [`PLUGIN_OUT`] and [`PLUGIN_IN`] records.
pub const PLUGIN: &str = "plugin";
/// A letter a plugin sent through the router.
pub const PLUGIN_OUT: &str = "plugin_out";
/// A letter the router took to a plugin.
pub const PLUGIN_IN: &str = "plugin_in";
/// The opt-in kind of hook chains.
pub const HOOK: &str = "hook";

/// One plugin entry, as [`EntryRun`] gives it.
pub struct PluginEntry {
    pub plugin: String,
    pub entry: String,
    pub name: String,
    pub host: bool,
    pub us: u64,
    pub outcome: &'static str,
    pub fault: Option<String>,
}

/// The opt-in kinds a stream named.
#[derive(Clone, Copy, Default)]
struct Wants {
    backend: bool,
    plugin: bool,
    hook: bool,
}

impl Wants {
    fn of(kinds: &[String]) -> Wants {
        Wants {
            backend: kinds.iter().any(|k| k == BACKEND),
            plugin: kinds.iter().any(|k| k == PLUGIN),
            hook: kinds.iter().any(|k| k == HOOK),
        }
    }
}

/// A link up now: its number and since when (unix ms).
#[derive(Clone, Copy)]
struct LinkInfo {
    link: u64,
    since: u64,
}

/// An [`Event`] and when it happened (unix ms).
pub struct Tapped {
    pub at: u64,
    pub event: Event,
}

/// Where the wire's hooks put what they see and each stream reads it.
pub struct DebugHub {
    tx: broadcast::Sender<Arc<Tapped>>,
    readers: AtomicUsize,
    /// The callers of the streams open now, once per stream.
    tappers: Mutex<Vec<Address>>,
    wire: Mutex<Option<WireNode>>,
    log: PathBuf,
    /// The links up now, by client.
    links: Mutex<HashMap<Address, LinkInfo>>,
    next_link: AtomicU64,
    /// This server, for `debug.state`.
    home: PathBuf,
    node: Mutex<Option<Address>>,
    started: u64,
    /// The streams that asked for backend lines; the backend tap is set
    /// while there is one.
    backend_readers: Mutex<usize>,
    /// The gateway's open streams, to name a chunk read mid-stream.
    streams: Mutex<Option<Arc<StreamBook>>>,
    /// The last ten minutes of records, for `debug.since`.
    ring: Mutex<Ring>,
}

/// Who reads the plugin entry sink and the route tap, across every hub in
/// the process, and which hub they feed.
struct PluginTaps {
    /// One per reader that named `plugin`, the newest last.
    readers: Vec<Weak<DebugHub>>,
    /// The hub the taps feed now.
    feeds: Weak<DebugHub>,
}

static PLUGIN_TAPS: Mutex<PluginTaps> = Mutex::new(PluginTaps {
    readers: Vec::new(),
    feeds: Weak::new(),
});

/// Who reads hook chains, across every hub in the process: one per reader
/// that named `hook`. The chain tap is set while there is one.
static HOOK_READERS: Mutex<Vec<Weak<DebugHub>>> = Mutex::new(Vec::new());

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl DebugHub {
    /// `log_dir`: where `server.log` is; `home`: the server's home.
    pub fn new(log_dir: &Path, home: &Path) -> Arc<DebugHub> {
        Arc::new(DebugHub {
            tx: broadcast::channel(CAPACITY).0,
            readers: AtomicUsize::new(0),
            tappers: Mutex::new(Vec::new()),
            wire: Mutex::new(None),
            log: log_dir.join(LOG_FILE),
            links: Mutex::new(HashMap::new()),
            next_link: AtomicU64::new(1),
            home: home.to_path_buf(),
            node: Mutex::new(None),
            started: now_ms(),
            backend_readers: Mutex::new(0),
            streams: Mutex::new(None),
            ring: Mutex::new(Ring::default()),
        })
    }

    /// Starts the replay ring: a reader of the hub, as a tap that names
    /// `plugin` but no tapper, that keeps each record it renders. It runs
    /// until the task is aborted.
    pub fn start_ring(self: &Arc<DebugHub>) -> tokio::task::JoinHandle<()> {
        let wants = Wants {
            backend: false,
            plugin: true,
            hook: false,
        };
        let mut reader = Reader::ring(self.join(None, wants));
        let hub = self.clone();
        tokio::spawn(async move {
            while let Some(record) = reader.next().await {
                lock(&hub.ring).push(record, now_ms());
            }
        })
    }

    /// What the ring holds from `ms` ago (all it holds for 0), and how far
    /// back it holds.
    pub fn replay(&self, ms: u64) -> (d::Ring, Vec<d::Record>) {
        let now = now_ms();
        let from = if ms == 0 { 0 } else { now.saturating_sub(ms) };
        let mut ring = lock(&self.ring);
        (ring.held(now), ring.since(from, now))
    }

    /// The gateway's book of open streams (the server hands it over once
    /// the gateway is up).
    pub fn set_streams(&self, streams: Option<Arc<StreamBook>>) {
        *lock(&self.streams) = streams;
    }

    /// The gateway stream a chunk or close to a client belongs to.
    fn stream_of(&self, env: &Envelope) -> Option<OpenStream> {
        if !matches!(env.kind, Kind::StreamChunk | Kind::StreamClose)
            || service_of(&env.from) != Some("gateway")
        {
            return None;
        }
        let open = env.cause?;
        lock(&self.streams).as_ref()?.get(&env.to, open)
    }

    /// The node this server is, for `debug.state`.
    pub fn set_node(&self, node: Address) {
        *lock(&self.node) = Some(node);
    }

    /// The number of `peer`'s link up now; 0 when none is.
    fn link_of(&self, peer: &Address) -> u64 {
        lock(&self.links).get(peer).map_or(0, |l| l.link)
    }

    /// The wire node whose links `debug.clients` lists.
    pub fn set_wire(&self, wire: Option<WireNode>) {
        *lock(&self.wire) = wire;
    }

    /// Puts an event on the hub, built only while a stream or the ring reads.
    pub fn publish(&self, event: impl FnOnce() -> Event) {
        if self.readers.load(Ordering::Relaxed) == 0 {
            return;
        }
        let _ = self.tx.send(Arc::new(Tapped {
            at: now_ms(),
            event: event(),
        }));
    }

    /// The wire's tap: every envelope but acks, busies and the stream
    /// chunks the debug service sends (the records themselves). It holds
    /// the hub weakly, so the wire node and the hub never keep each other
    /// alive.
    pub fn peer_tap(self: &Arc<DebugHub>) -> PeerTap {
        let hub = Arc::downgrade(self);
        Arc::new(move |peer: &Peer, dir: TapDir, env: &Envelope| {
            if matches!(env.kind, Kind::Ack | Kind::Busy) || carries_records(env) {
                return;
            }
            if let Some(hub) = hub.upgrade()
                && hub.readers.load(Ordering::Relaxed) > 0
            {
                let link = hub.link_of(&peer.addr);
                hub.publish(|| Event::Envelope {
                    dir,
                    peer: peer.addr.clone(),
                    link,
                    env: Box::new(env.clone()),
                });
            }
        })
    }

    /// The wire's link-up hook: numbers the link, even while nobody taps.
    pub fn link_up(self: &Arc<DebugHub>) -> LinkUpFn {
        let hub = Arc::downgrade(self);
        Arc::new(move |peer: &Peer| {
            if let Some(hub) = hub.upgrade() {
                let link = hub.next_link.fetch_add(1, Ordering::Relaxed);
                let info = LinkInfo {
                    link,
                    since: now_ms(),
                };
                lock(&hub.links).insert(peer.addr.clone(), info);
                hub.publish(|| Event::Link(peer.addr.clone(), link));
            }
        })
    }

    /// Called from the wire's link-down hook. A peer's links come up and
    /// go down in turn (one wire task each), so its address is the key.
    pub fn link_down(&self, peer: &Peer) {
        let link = lock(&self.links).remove(&peer.addr).map_or(0, |l| l.link);
        self.publish(|| Event::Unlink(peer.addr.clone(), link));
    }

    /// A reader for a stream whose caller is `me` and that named `wants`.
    fn subscribe(self: &Arc<DebugHub>, me: &Address, wants: Wants) -> Subscribed {
        self.join(Some(me.clone()), wants)
    }

    /// A reader of the hub: a stream's, whose caller `me` is listed as a
    /// tapper, or the ring's (`None`).
    fn join(self: &Arc<DebugHub>, me: Option<Address>, wants: Wants) -> Subscribed {
        if let Some(me) = &me {
            lock(&self.tappers).push(me.clone());
        }
        // Count first: an event put on the hub after `subscribe` is never
        // skipped for want of a reader.
        self.readers.fetch_add(1, Ordering::Relaxed);
        let rx = self.tx.subscribe();
        if wants.backend {
            let mut n = lock(&self.backend_readers);
            if *n == 0 {
                io_tap::set_sink(Some(self.backend_sink()));
            }
            *n += 1;
        }
        if wants.hook {
            let mut readers = lock(&HOOK_READERS);
            if readers.is_empty() {
                hook_tap::set_chain_tap(Some(hook_sink()));
            }
            readers.push(Arc::downgrade(self));
        }
        if wants.plugin {
            let mut taps = lock(&PLUGIN_TAPS);
            if taps.readers.is_empty() {
                self.feed_plugin_taps(&mut taps);
            }
            taps.readers.push(Arc::downgrade(self));
        }
        Subscribed {
            rx,
            hub: self.clone(),
            me,
            wants,
        }
    }

    /// Points the plugin entry sink and the route tap at this hub.
    fn feed_plugin_taps(self: &Arc<DebugHub>, taps: &mut PluginTaps) {
        entry_tap::set_sink(Some(self.plugin_sink()));
        route::set_route_tap(Some(self.route_sink()));
        taps.feeds = Arc::downgrade(self);
    }

    /// Plugin entries onto the hub; holds the hub weakly.
    fn plugin_sink(self: &Arc<DebugHub>) -> entry_tap::EntrySink {
        let hub = Arc::downgrade(self);
        Arc::new(move |e: &EntryRun<'_>| {
            if let Some(hub) = hub.upgrade() {
                hub.publish(|| {
                    Event::Plugin(Box::new(PluginEntry {
                        plugin: e.plugin.to_string(),
                        entry: e.entry.to_string(),
                        name: e.name.to_string(),
                        host: e.host,
                        us: u64::try_from(e.took.as_micros()).unwrap_or(u64::MAX),
                        outcome: e.outcome.as_str(),
                        fault: e.fault.map(|f| cut_str(f, LONG).to_string()),
                    }))
                });
            }
        })
    }

    /// The letters plugins send and get onto the hub, each once the router
    /// knows how it went; holds the hub weakly. A busy answer is left out:
    /// the letter comes back and its next try is recorded.
    fn route_sink(self: &Arc<DebugHub>) -> RouteTap {
        let hub = Arc::downgrade(self);
        Arc::new(move |letter: &Letter| {
            let (plugin, sent) = match (plugin_of(&letter.from), plugin_of(&letter.to)) {
                (Some(p), _) => (p, true),
                (None, Some(p)) => (p, false),
                (None, None) => return None,
            };
            // A local body is the actor's own (a wake, a timer): no wire form.
            let payload = letter.payload.as_wire()?.clone();
            let env = Envelope {
                ver: letter.ver,
                kind: letter.kind,
                id: letter.id,
                from: letter.from.clone(),
                to: letter.to.clone(),
                grant: letter.grant.clone(),
                cause: letter.cause,
                payload,
            };
            let hub = hub.clone();
            let done: RouteSeen = Box::new(move |went: Result<(), &SendError>| {
                let refused = match went {
                    Ok(()) => None,
                    Err(SendError::Busy { .. }) => return,
                    Err(SendError::Refused { code, message }) => {
                        Some(((*code).to_string(), message.clone()))
                    }
                    Err(other) => {
                        Some((codes::UNAVAILABLE.as_str().to_string(), other.to_string()))
                    }
                };
                if let Some(hub) = hub.upgrade() {
                    hub.publish(|| {
                        Event::Route(Box::new(Routed {
                            plugin,
                            sent,
                            env,
                            refused,
                        }))
                    });
                }
            });
            Some(done)
        })
    }

    /// Backend lines onto the hub; holds the hub weakly.
    fn backend_sink(self: &Arc<DebugHub>) -> io_tap::IoSink {
        let hub = Arc::downgrade(self);
        Arc::new(move |l: &IoLine<'_>| {
            if let Some(hub) = hub.upgrade() {
                hub.publish(|| Event::Backend {
                    pid: l.pid,
                    program: l.program.to_string(),
                    stream: l.stream,
                    line: l.line.to_string(),
                });
            }
        })
    }

    /// The clients linked now, by address.
    pub fn linked(&self) -> Vec<d::LinkedClient> {
        let peers = lock(&self.wire)
            .as_ref()
            .map(WireNode::linked)
            .unwrap_or_default();
        let links = lock(&self.links).clone();
        let streams = lock(&self.streams).clone();
        let mut out: Vec<d::LinkedClient> = peers
            .into_iter()
            .map(|p| {
                let info = links.get(&p.addr).copied();
                let version = streams.as_ref().and_then(|s| s.client_version(&p.addr));
                linked_client(p, info, version)
            })
            .collect();
        out.sort_by(|a, b| a.address.cmp(&b.address));
        out
    }

    /// This server, for `debug.state`.
    pub fn server_info(&self) -> d::ServerInfo {
        let mut tappers: Vec<String> = lock(&self.tappers)
            .iter()
            .map(ToString::to_string)
            .collect();
        tappers.sort();
        d::ServerInfo {
            version: env!("CARGO_PKG_VERSION").to_string(),
            pid: std::process::id(),
            started: self.started,
            home: self.home.display().to_string(),
            node: lock(&self.node)
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default(),
            tappers,
        }
    }
}

/// Hook chains onto every hub a reader reads; holds the hubs weakly.
fn hook_sink() -> hook_tap::ChainTap {
    Arc::new(|c: &ChainRun<'_>| {
        let mut hubs: Vec<Arc<DebugHub>> = Vec::new();
        for hub in lock(&HOOK_READERS).iter().filter_map(Weak::upgrade) {
            if !hubs.iter().any(|h| Arc::ptr_eq(h, &hub)) {
                hubs.push(hub);
            }
        }
        if hubs.is_empty() {
            return;
        }
        let body = chain_body(c).to_string();
        for hub in hubs {
            hub.publish(|| Event::Hook {
                point: c.point.to_string(),
                body: body.clone(),
            });
        }
    })
}

/// A hook chain as a record's body: the point, its time, the verdict,
/// and each plugin's verdict, time, code and whether it was lost. No
/// reason or text: what a plugin wrote about a message stays out.
fn chain_body(c: &ChainRun<'_>) -> serde_json::Value {
    let verdict = |out: Option<&pb::thread::HookVerdictOut>| {
        hook_tap::verdict_name(out.map_or(0, |o| o.verdict))
    };
    let answers: Vec<serde_json::Value> = (c.reply.answers.iter())
        .map(|a| {
            serde_json::json!({
                "plugin": a.plugin,
                "verdict": verdict(a.out.as_ref()),
                "ms": a.ms,
                "code": a.code,
                "lost": a.lost,
            })
        })
        .collect();
    serde_json::json!({
        "point": c.point,
        "us": u64::try_from(c.took.as_micros()).unwrap_or(u64::MAX),
        "verdict": verdict(c.reply.out.as_ref()),
        "chips": c.reply.chips.len(),
        "answers": answers,
    })
}

/// `claude` for `/usr/bin/claude` or `C:\bin\claude.exe`.
pub fn program_name(program: &str) -> &str {
    let base = program.rsplit(['/', '\\']).next().unwrap_or(program);
    base.strip_suffix(".exe").unwrap_or(base)
}

/// The plugin an address is or is within: `h7://o/n/plugin/notes` for
/// `h7://o/n/plugin/notes/...`.
fn plugin_of(addr: &Address) -> Option<Address> {
    let (_, name) = addr.pairs().find(|(kind, _)| *kind == "plugin")?;
    addr.node_address().child("plugin", name).ok()
}

/// A stream chunk from the debug service: what carries records to a tap.
fn carries_records(env: &Envelope) -> bool {
    env.kind == Kind::StreamChunk && service_of(&env.from) == Some("debug")
}

/// The thread an address is or is within: `h7://o/n/thread/3` for
/// `h7://o/n/thread/3/...`; `None` when it is no thread's.
pub fn thread_of(addr: &Address) -> Option<String> {
    let text = addr.to_string();
    let at = text.find("/thread/")?;
    let rest = &text[at + "/thread/".len()..];
    let id = rest.split('/').next().filter(|id| !id.is_empty())?;
    Some(format!("{}/thread/{id}", &text[..at]))
}

/// The thread an envelope goes to or comes from, if either is one.
fn thread_of_env(env: &Envelope) -> Option<String> {
    thread_of(&env.to).or_else(|| thread_of(&env.from))
}

fn linked_client(
    p: Peer,
    info: Option<LinkInfo>,
    client_version: Option<String>,
) -> d::LinkedClient {
    let kind = match p.kind {
        PeerKind::Client => "client",
        PeerKind::Node => "node",
        PeerKind::Agent => "agent",
    };
    d::LinkedClient {
        address: p.addr.to_string(),
        kind: kind.to_string(),
        version: p.ver,
        features: p.features.into_iter().collect(),
        link: info.map(|i| i.link),
        since: info.map(|i| i.since),
        client_version,
    }
}

/// A reader of the hub; counted while it lives.
struct Subscribed {
    rx: broadcast::Receiver<Arc<Tapped>>,
    hub: Arc<DebugHub>,
    /// The stream's caller, listed as a tapper; `None` for the ring.
    me: Option<Address>,
    wants: Wants,
}

impl Drop for Subscribed {
    fn drop(&mut self) {
        if self.wants.backend {
            let mut n = lock(&self.hub.backend_readers);
            *n = n.saturating_sub(1);
            if *n == 0 {
                io_tap::set_sink(None);
            }
        }
        if self.wants.hook {
            let mut readers = lock(&HOOK_READERS);
            let me = Arc::downgrade(&self.hub);
            if let Some(at) = readers.iter().position(|w| w.ptr_eq(&me)) {
                readers.remove(at);
            }
            if readers.is_empty() {
                hook_tap::set_chain_tap(None);
            }
        }
        if self.wants.plugin {
            let mut taps = lock(&PLUGIN_TAPS);
            let me = Arc::downgrade(&self.hub);
            if let Some(at) = taps.readers.iter().position(|w| w.ptr_eq(&me)) {
                taps.readers.remove(at);
            }
            if taps.readers.is_empty() {
                entry_tap::set_sink(None);
                route::set_route_tap(None);
                taps.feeds = Weak::new();
            } else if taps.feeds.ptr_eq(&me) && !taps.readers.iter().any(|w| w.ptr_eq(&me)) {
                // No reader of this hub is left: the newest hub with one
                // gets the taps.
                if let Some(next) = taps.readers.iter().rev().find_map(|w| w.upgrade()) {
                    next.feed_plugin_taps(&mut taps);
                }
            }
        }
        self.hub.readers.fetch_sub(1, Ordering::Relaxed);
        let Some(me) = &self.me else {
            return;
        };
        let mut tappers = lock(&self.hub.tappers);
        if let Some(at) = tappers.iter().position(|t| t == me) {
            tappers.swap_remove(at);
        }
    }
}

/// `server.log` from where a stream started: the lines appended since the
/// last look. A file that got shorter was rotated: it is read from its start.
pub struct LogTail {
    path: PathBuf,
    pos: u64,
    partial: String,
}

impl LogTail {
    /// From the end of the file as it is now (its start if it is not there yet).
    pub fn at_end(path: PathBuf) -> LogTail {
        let pos = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        LogTail {
            path,
            pos,
            partial: String::new(),
        }
    }

    /// The whole lines appended since the last look (at most [`LOG_READ`]
    /// bytes a look). A file that cannot be read now gives none.
    pub fn read_new(&mut self) -> Vec<String> {
        let Ok(mut file) = File::open(&self.path) else {
            return Vec::new();
        };
        let len = file.metadata().map(|m| m.len()).unwrap_or(0);
        if len < self.pos {
            self.pos = 0;
            self.partial.clear();
        }
        if len == self.pos || file.seek(SeekFrom::Start(self.pos)).is_err() {
            return Vec::new();
        }
        let mut bytes = Vec::new();
        let Ok(n) = file.take(LOG_READ).read_to_end(&mut bytes) else {
            return Vec::new();
        };
        self.pos += n as u64;
        self.partial.push_str(&String::from_utf8_lossy(&bytes));
        let mut lines = Vec::new();
        while let Some(end) = self.partial.find('\n') {
            let line: String = self.partial.drain(..=end).collect();
            let line = line.trim_end_matches(['\n', '\r']);
            if !line.is_empty() {
                lines.push(line.to_string());
            }
        }
        lines
    }
}

/// The level of a `server.log` record (`2026-12-27T20:48:45.123Z  INFO ...`);
/// empty for a line that continues a record.
pub fn log_level(line: &str) -> &str {
    line.split_whitespace()
        .nth(1)
        .filter(|l| matches!(*l, "TRACE" | "DEBUG" | "INFO" | "WARN" | "ERROR"))
        .unwrap_or("")
}

/// What an envelope is: `call commands.run`, `stream_open threads.transcript`,
/// `event threads.created`, `reply`; a gateway stream item by what it
/// carries, `stream_chunk gateway.tree`.
pub fn name_of(env: &Envelope) -> String {
    let kind = env.kind.as_str();
    match env.kind {
        Kind::StreamChunk => match server_event(env).as_ref().and_then(event_name) {
            Some(what) => format!("{kind} gateway.{what}"),
            None => kind.to_string(),
        },
        Kind::Call | Kind::StreamOpen => {
            let target = pb::common::Call::decode(env.payload.as_ref())
                .ok()
                .and_then(|c| c.target)
                .map(|t| match t {
                    pb::common::call::Target::Method(m) | pb::common::call::Target::Remote(m) => m,
                });
            match (service_of(&env.to), target) {
                (_, Some(t)) if t.contains('.') => format!("{kind} {t}"),
                (Some(svc), Some(t)) => format!("{kind} {svc}.{t}"),
                (None, Some(t)) => format!("{kind} {t}"),
                (_, None) => kind.to_string(),
            }
        }
        Kind::Event => {
            let name = pb::common::Event::decode(env.payload.as_ref())
                .ok()
                .and_then(|e| e.name)
                .map(|n| match n {
                    pb::common::event::Name::Event(e) | pb::common::event::Name::Remote(e) => e,
                });
            let svc = service_of(&env.from).or_else(|| service_of(&env.to));
            match (svc, name) {
                (_, Some(n)) if n.contains('.') => format!("{kind} {n}"),
                (Some(svc), Some(n)) => format!("{kind} {svc}.{n}"),
                (None, Some(n)) => format!("{kind} {n}"),
                (_, None) => kind.to_string(),
            }
        }
        _ => kind.to_string(),
    }
}

/// Which field of a `ServerEvent` is set; `None` unless exactly one is.
fn event_name(e: &pb::gateway::ServerEvent) -> Option<&'static str> {
    let set = [
        ("attach", e.attach.is_some()),
        ("tree", e.tree.is_some()),
        ("summary", e.summary.is_some()),
        ("log", e.log.is_some()),
        ("failure", e.failure.is_some()),
        ("intent", e.intent.is_some()),
    ];
    let mut names = set.iter().filter(|(_, on)| *on).map(|(name, _)| *name);
    match (names.next(), names.next()) {
        (Some(name), None) => Some(name),
        _ => None,
    }
}

/// A state-tree batch for a person: its flags, then its changes in order,
/// each with the node's address and type. A run of sets on one node is one
/// change whose `set` names each property and its value (`null`: cleared);
/// a node that went is `"removed": true`. A property the schema does not
/// name prints as `#<number>`.
pub fn tree_view(batch: &pb::gateway::TreeBatch, types: Option<&NodeTypes>) -> serde_json::Value {
    tree_view_typed(batch, types, None)
}

/// [`tree_view`], with each value the schema types as a message or an
/// enum read through `json` (contract spec 8.5): a plugin's UI tree (a
/// `Mount`'s `nodes`) prints as its components, an enum by its value's
/// name. A secret field prints as `[secret]`.
pub fn tree_view_typed(
    batch: &pb::gateway::TreeBatch,
    types: Option<&NodeTypes>,
    json: Option<&Json>,
) -> serde_json::Value {
    use serde_json::{Map, Value, json};
    let mut changes: Vec<Value> = Vec::new();
    for delta in &batch.deltas {
        if let Some(set) = &delta.set {
            let prop = prop_name(types, &set.node_type, set.prop);
            let value = set.value.as_ref().map_or(Value::Null, |v| {
                prop_value(json, &set.node_type, set.prop, v)
            });
            let same_node = changes
                .last()
                .is_some_and(|c| c["node"] == set.node.as_str() && c["set"].is_object());
            if same_node
                && let Some(Value::Object(props)) =
                    changes.last_mut().and_then(|c| c.get_mut("set"))
            {
                props.insert(prop, value);
            } else {
                let mut props = Map::new();
                props.insert(prop, value);
                changes.push(json!({ "node": set.node, "type": set.node_type, "set": props }));
            }
        } else if let Some(gone) = &delta.removed {
            changes.push(json!({ "node": gone.node, "type": gone.node_type, "removed": true }));
        }
    }
    let mut view = Map::new();
    view.insert("full".into(), batch.full.into());
    view.insert("live".into(), batch.live.into());
    if batch.reset_ephemeral {
        view.insert("reset_ephemeral".into(), true.into());
    }
    if !batch.resets.is_empty() {
        view.insert("resets".into(), batch.resets.clone().into());
    }
    view.insert("changes".into(), changes.into());
    if !batch.marks.is_empty() {
        let marks: Map<String, Value> = batch
            .marks
            .iter()
            .map(|m| (m.thread.clone(), m.seq.into()))
            .collect();
        view.insert("marks".into(), marks.into());
    }
    Value::Object(view)
}

/// A property's name in its node type's schema; `#<n>` when it has none.
fn prop_name(types: Option<&NodeTypes>, node_type: &str, n: u32) -> String {
    types
        .and_then(|t| t.for_name(node_type))
        .and_then(|t| t.props.iter().find(|p| p.n == n))
        .map_or_else(|| format!("#{n}"), |p| p.name.to_string())
}

/// Whether the schema marks a field secret.
fn secret_field(message: &str, field: &str) -> bool {
    registry::SECRET_FIELDS
        .iter()
        .any(|&(m, f)| m == message && f == field)
}

/// A property's value, read through its node type's schema when it holds
/// a message (or a list of them) or an enum; else as [`value_json`].
fn prop_value(
    json: Option<&Json>,
    node_type: &str,
    n: u32,
    v: &pb::tree::Value,
) -> serde_json::Value {
    let Some(json) = json else {
        return value_json(v);
    };
    if let Some(message) = json.prop_message(node_type, n) {
        let read = |bytes: &[u8]| {
            json.redacted(&message, bytes, &secret_field)
                .ok()
                .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        };
        if let Some(x) = v.raw.as_deref().and_then(&read) {
            return x;
        }
        if let Some(list) = &v.items {
            let items: Option<Vec<serde_json::Value>> = list
                .items
                .iter()
                .map(|i| i.raw.as_deref().and_then(&read))
                .collect();
            if let Some(items) = items {
                return items.into();
            }
        }
    }
    let number = v
        .int
        .and_then(|x| i32::try_from(x).ok())
        .or_else(|| v.uint.and_then(|x| i32::try_from(x).ok()));
    if let Some(number) = number
        && let Some(name) = json.prop_enum(node_type, n, number)
    {
        return name.into();
    }
    value_json(v)
}

/// A log page for a person: each stored entry's seq, kind, actor and cause
/// (the request it came from), and its payload's size.
pub fn log_view(batch: &pb::gateway::LogBatch) -> serde_json::Value {
    use serde_json::json;
    let entries: Vec<serde_json::Value> = batch
        .entries
        .iter()
        .map(|bytes| match LogEntry::decode(bytes) {
            Ok(e) => json!({
                "seq": e.seq,
                "kind": e.kind,
                "actor": e.actor.to_string(),
                "cause": e.cause.map(|c| c.to_string()),
                "time_ms": e.time_ms,
                "taint": e.taint,
                "bytes": e.payload.len(),
            }),
            Err(_) => json!({ "bytes": bytes.len(), "error": "does not decode" }),
        })
        .collect();
    json!({
        "thread": batch.thread,
        "reset": batch.reset,
        "live": batch.live,
        "entries": entries,
    })
}

/// A `tree.Value` as plain JSON: bytes as hex, a map's keys sorted.
fn value_json(v: &pb::tree::Value) -> serde_json::Value {
    use serde_json::Value;
    if let Some(b) = v.flag {
        b.into()
    } else if let Some(n) = v.int {
        n.into()
    } else if let Some(n) = v.uint {
        n.into()
    } else if let Some(f) = v.real {
        serde_json::Number::from_f64(f).map_or_else(|| f.to_string().into(), Value::Number)
    } else if let Some(s) = &v.text {
        s.clone().into()
    } else if let Some(b) = &v.raw {
        hex::encode(b).into()
    } else if let Some(a) = &v.addr {
        a.clone().into()
    } else if let Some(t) = v.time {
        t.into()
    } else if let Some(l) = &v.items {
        l.items.iter().map(value_json).collect::<Vec<_>>().into()
    } else if let Some(m) = &v.dict {
        let mut entries: Vec<_> = m.entries.iter().collect();
        entries.sort_by(|a, b| a.0.cmp(b.0));
        Value::Object(
            entries
                .into_iter()
                .map(|(k, v)| (k.clone(), value_json(v)))
                .collect(),
        )
    } else {
        Value::Null
    }
}

/// Cuts `s` to at most `max` bytes, on a character boundary.
fn cut_str(s: &str, max: usize) -> &str {
    let mut end = max.min(s.len());
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn cut_strings(v: &mut serde_json::Value) {
    match v {
        serde_json::Value::String(s) if s.len() > LONG => {
            *s = format!("{}... ({} bytes)", cut_str(s, LONG), s.len());
        }
        serde_json::Value::Array(a) => a.iter_mut().for_each(cut_strings),
        serde_json::Value::Object(o) => o.values_mut().for_each(cut_strings),
        _ => {}
    }
}

/// A dumped envelope line as a record body: without `payload_hex` when
/// the typed `payload` says the same, and at most [`MAX_BODY`] bytes (long
/// strings cut first, then only the envelope's kind and ids kept).
pub fn shape_body(line: &str) -> String {
    shape_record(line, None)
}

/// [`shape_body`] with a state-tree batch's [`tree_view`] as `tree`. A body
/// too big drops the typed payload first (the view says the same), then
/// cuts long strings, then keeps the first changes and counts the rest
/// (`"more"`).
pub fn shape_record(line: &str, tree: Option<serde_json::Value>) -> String {
    shape_with(line, tree, serde_json::Map::new())
}

/// [`shape_record`] with `extra` keys added: the stream a chunk is on, a
/// log page's view, a refusal. A body cut to its ids keeps `stream` and
/// `refused`.
pub fn shape_with(
    line: &str,
    tree: Option<serde_json::Value>,
    extra: serde_json::Map<String, serde_json::Value>,
) -> String {
    let Ok(serde_json::Value::Object(mut map)) = serde_json::from_str(line) else {
        return cut_str(line, MAX_BODY).to_string();
    };
    if map.get("payload").is_some_and(|p| !p.is_null()) {
        map.remove("payload_hex");
    }
    let has_tree = tree.is_some();
    if let Some(tree) = tree {
        map.insert("tree".into(), tree);
    }
    map.extend(extra);
    let mut v = serde_json::Value::Object(map);
    let text = v.to_string();
    if text.len() <= MAX_BODY {
        return text;
    }
    if has_tree && let Some(payload) = v.get_mut("payload").and_then(|p| p.as_object_mut()) {
        payload.insert("body".into(), serde_json::Value::Null);
    }
    cut_strings(&mut v);
    let text = v.to_string();
    if text.len() <= MAX_BODY {
        return text;
    }
    if let Some(text) = cut_changes(&mut v) {
        return text;
    }
    let mut kept = serde_json::Map::new();
    if let serde_json::Value::Object(map) = &v {
        for key in ["kind", "id", "cause", "from", "to", "stream", "refused"] {
            if let Some(x) = map.get(key) {
                kept.insert(key.into(), x.clone());
            }
        }
    }
    kept.insert("cut".into(), format!("{} bytes", text.len()).into());
    serde_json::Value::Object(kept).to_string()
}

/// Keeps the first of a tree view's changes, as many as fit in
/// [`MAX_BODY`], and counts the rest in `more`. `None` when none fit.
fn cut_changes(v: &mut serde_json::Value) -> Option<String> {
    let tree = v.get_mut("tree")?.as_object_mut()?;
    let all = tree.get_mut("changes")?.as_array_mut()?.split_off(0);
    let total = all.len();
    let mut keep = total;
    while keep > 0 {
        keep /= 2;
        let tree = v.get_mut("tree")?.as_object_mut()?;
        tree.insert("changes".into(), all[..keep].to_vec().into());
        tree.insert("more".into(), (total - keep).into());
        let text = v.to_string();
        if text.len() <= MAX_BODY {
            return Some(text);
        }
    }
    None
}

fn record(at: u64, kind: &str, client: String, name: String, body: String) -> d::Record {
    d::Record {
        at,
        kind: kind.to_string(),
        client,
        name,
        body,
        link: None,
        thread: None,
    }
}

/// One `debug.tap` stream: the hub's events as records, its own link left
/// out. The ring's reader has no link of its own.
struct Reader {
    sub: Subscribed,
    me: Option<Address>,
    /// Its own link's records too.
    include_self: bool,
    dumper: Dumper,
    /// The tree's node types, to name a batch's properties.
    types: Option<NodeTypes>,
    /// The schema, to read a property that holds a message or an enum.
    json: Option<Json>,
    log: Option<LogTail>,
    tick: Option<tokio::time::Interval>,
    queued: VecDeque<d::Record>,
    done: bool,
}

impl Reader {
    fn new(sub: Subscribed, me: Address, include_self: bool, log: Option<LogTail>) -> Reader {
        Reader::with(sub, Some(me), include_self, log)
    }

    /// The ring's reader: every link's records, no log.
    fn ring(sub: Subscribed) -> Reader {
        Reader::with(sub, None, true, None)
    }

    fn with(
        sub: Subscribed,
        me: Option<Address>,
        include_self: bool,
        log: Option<LogTail>,
    ) -> Reader {
        let tick = log.as_ref().map(|_| {
            let mut t = tokio::time::interval(LOG_EVERY);
            t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            t
        });
        Reader {
            sub,
            me,
            include_self,
            dumper: Dumper::new(DumpOptions::default()),
            types: node_types().ok(),
            json: Json::services().ok(),
            log,
            tick,
            queued: VecDeque::new(),
            done: false,
        }
    }

    /// Whether `peer` is this stream's own client.
    fn mine(&self, peer: &Address) -> bool {
        self.me.as_ref().is_some_and(|me| me.is_within(peer))
    }

    fn render(&mut self, t: &Tapped) -> Option<d::Record> {
        let peer = match &t.event {
            Event::Envelope { peer, .. } | Event::Link(peer, _) | Event::Unlink(peer, _) => peer,
            Event::Backend {
                pid,
                program,
                stream,
                line,
            } => {
                if !self.sub.wants.backend {
                    return None;
                }
                let kind = match stream {
                    IoStream::In => "backend_in",
                    IoStream::Out => "backend_out",
                    IoStream::Err => "backend_err",
                };
                let name = match pid {
                    Some(pid) => format!("{} {pid}", program_name(program)),
                    None => program_name(program).to_string(),
                };
                return Some(record(t.at, kind, String::new(), name, line.clone()));
            }
            Event::Plugin(e) => {
                if !self.sub.wants.plugin {
                    return None;
                }
                let client = lock(&self.sub.hub.node)
                    .as_ref()
                    .and_then(|n| n.child("plugin", &e.plugin).ok())
                    .map(|a| a.to_string())
                    .unwrap_or_default();
                let body = serde_json::json!({
                    "plugin": e.plugin,
                    "entry": e.entry,
                    "name": e.name,
                    "host": e.host,
                    "us": e.us,
                    "outcome": e.outcome,
                    "fault": e.fault,
                });
                let name = format!("{} {}", e.plugin, e.name);
                return Some(record(t.at, PLUGIN, client, name, body.to_string()));
            }
            Event::Route(r) => {
                if !self.sub.wants.plugin {
                    return None;
                }
                return Some(self.routed(t.at, r));
            }
            Event::Hook { point, body } => {
                if !self.sub.wants.hook {
                    return None;
                }
                return Some(record(
                    t.at,
                    HOOK,
                    String::new(),
                    point.clone(),
                    body.clone(),
                ));
            }
        };
        if self.mine(peer) {
            if matches!(t.event, Event::Unlink(..)) {
                self.done = true;
            }
            if !self.include_self || self.done {
                return None;
            }
        }
        match &t.event {
            Event::Envelope {
                dir,
                peer,
                link,
                env,
            } => {
                let kind = match dir {
                    TapDir::In => "in",
                    TapDir::Out => "out",
                };
                let line = self.dumper.line(env);
                let event = server_event(env);
                let tree = event
                    .as_ref()
                    .and_then(|e| e.tree.as_ref())
                    .map(|batch| tree_view_typed(batch, self.types.as_ref(), self.json.as_ref()));
                let mut extra = serde_json::Map::new();
                if let Some(log) = event.as_ref().and_then(|e| e.log.as_ref()) {
                    extra.insert("log".into(), log_view(log));
                }
                let mut name = name_of(env);
                if let Some(stream) = self.sub.hub.stream_of(env) {
                    if name == env.kind.as_str() {
                        name = format!("{name} gateway.{}", stream.kind);
                    }
                    let named = serde_json::json!({ "kind": stream.kind, "target": stream.target });
                    extra.insert("stream".into(), named);
                }
                let body = shape_with(&line, tree, extra);
                let mut r = record(t.at, kind, peer.to_string(), name, body);
                r.link = (*link > 0).then_some(*link);
                r.thread = thread_of_env(env);
                Some(r)
            }
            Event::Backend { .. } | Event::Plugin(_) | Event::Route(_) | Event::Hook { .. } => None,
            Event::Link(peer, link) | Event::Unlink(peer, link) => {
                let kind = if matches!(t.event, Event::Link(..)) {
                    "link"
                } else {
                    "unlink"
                };
                let mut r = record(t.at, kind, peer.to_string(), String::new(), String::new());
                r.link = (*link > 0).then_some(*link);
                Some(r)
            }
        }
    }

    /// A plugin's letter: typed and hidden as a client's envelope is, with
    /// the refusal when it was refused.
    fn routed(&mut self, at: u64, r: &Routed) -> d::Record {
        let kind = if r.sent { PLUGIN_OUT } else { PLUGIN_IN };
        let line = self.dumper.line(&r.env);
        let mut extra = serde_json::Map::new();
        if let Some((code, message)) = &r.refused {
            let refused = serde_json::json!({ "code": code, "message": cut_str(message, LONG) });
            extra.insert("refused".into(), refused);
        }
        let body = shape_with(&line, None, extra);
        let mut out = record(at, kind, r.plugin.to_string(), name_of(&r.env), body);
        out.thread = thread_of_env(&r.env);
        out
    }

    fn read_log(&mut self) {
        let Some(log) = &mut self.log else {
            return;
        };
        let at = now_ms();
        for line in log.read_new() {
            let level = log_level(&line).to_string();
            let body = cut_str(&line, MAX_BODY).to_string();
            self.queued
                .push_back(record(at, "log", String::new(), level, body));
        }
    }

    async fn next(&mut self) -> Option<d::Record> {
        loop {
            if let Some(r) = self.queued.pop_front() {
                return Some(r);
            }
            if self.done {
                return None;
            }
            let got = {
                let (rx, tick) = (&mut self.sub.rx, &mut self.tick);
                tokio::select! {
                    got = rx.recv() => Some(got),
                    () = async {
                        match tick {
                            Some(t) => {
                                t.tick().await;
                            }
                            None => std::future::pending::<()>().await,
                        }
                    } => None,
                }
            };
            match got {
                Some(Ok(t)) => {
                    if let Some(r) = self.render(&t) {
                        return Some(r);
                    }
                }
                Some(Err(RecvError::Lagged(n))) => {
                    let lost = record(
                        now_ms(),
                        "lost",
                        String::new(),
                        String::new(),
                        n.to_string(),
                    );
                    return Some(lost);
                }
                Some(Err(RecvError::Closed)) => return None,
                None => self.read_log(),
            }
        }
    }
}

/// Whether a ring record goes to a `debug.since` caller `me`: plugin
/// records only when it named `plugin`, its own link's only when it asked.
fn replayed(r: &d::Record, wants: Wants, me: &Address, include_self: bool) -> bool {
    if matches!(r.kind.as_str(), PLUGIN | PLUGIN_OUT | PLUGIN_IN) {
        return wants.plugin;
    }
    if r.kind == HOOK {
        return wants.hook;
    }
    let mine = r
        .client
        .parse::<Address>()
        .is_ok_and(|peer| me.is_within(&peer));
    include_self || !mine
}

/// The `debug` service.
pub struct DebugTap {
    hub: Arc<DebugHub>,
}

impl DebugTap {
    pub fn new(hub: Arc<DebugHub>) -> DebugTap {
        DebugTap { hub }
    }
}

impl DebugService<CallCtx> for DebugTap {
    fn tap<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: d::TapRequest,
    ) -> rt::BoxStream<'a, Result<d::TapReply, DebugError>> {
        let log = req.logs.then(|| LogTail::at_end(self.hub.log.clone()));
        let wants = Wants::of(&req.kinds);
        let reader = Reader::new(
            self.hub.subscribe(ctx.caller(), wants),
            ctx.caller().clone(),
            req.include_self.unwrap_or(false),
            log,
        );
        Box::pin(futures_util::stream::unfold(reader, |mut r| async move {
            let record = r.next().await?;
            Some((
                Ok(d::TapReply {
                    record: Some(record),
                }),
                r,
            ))
        }))
    }

    fn since<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: d::SinceRequest,
    ) -> rt::BoxStream<'a, Result<d::SinceReply, DebugError>> {
        let (ring, records) = self.hub.replay(req.ms);
        let wants = Wants::of(&req.kinds);
        let me = ctx.caller().clone();
        let include_self = req.include_self.unwrap_or(false);
        let first = d::SinceReply {
            ring: Some(ring),
            record: None,
        };
        let rest = records
            .into_iter()
            .filter(move |r| replayed(r, wants, &me, include_self))
            .map(|r| d::SinceReply {
                ring: None,
                record: Some(r),
            });
        Box::pin(futures_util::stream::iter(
            std::iter::once(first).chain(rest).map(Ok),
        ))
    }

    fn clients<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        _req: d::ClientsRequest,
    ) -> rt::BoxFuture<'a, Result<d::ClientsReply, DebugError>> {
        let clients = self.hub.linked();
        Box::pin(async move { Ok(d::ClientsReply { clients }) })
    }

    fn state<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        _req: d::StateRequest,
    ) -> rt::BoxFuture<'a, Result<d::StateReply, DebugError>> {
        let reply = d::StateReply {
            server: Some(self.hub.server_info()),
            clients: self.hub.linked(),
        };
        Box::pin(async move { Ok(reply) })
    }
}

impl Hosted for DebugTap {
    fn key(&self) -> &'static str {
        "debug"
    }

    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        method: &str,
        args: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        debug::dispatch(self, ctx, method, args)
    }
}

/// The debug service as a system: its classifier and its actor. The server
/// hands the hub to the wire (`serve`).
pub struct DebugSystem {
    hub: Arc<DebugHub>,
    svc: Arc<dyn Hosted>,
    running: Mutex<Option<(Weak<Kernel>, AddrPattern)>>,
    /// The replay ring's task, from start to stop.
    ring: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl DebugSystem {
    pub fn new(booted: &Booted) -> DebugSystem {
        let hub = DebugHub::new(&booted.log_dir, &booted.home);
        DebugSystem {
            svc: Arc::new(DebugTap::new(hub.clone())),
            hub,
            running: Mutex::new(None),
            ring: Mutex::new(None),
        }
    }

    pub fn hub(&self) -> Arc<DebugHub> {
        self.hub.clone()
    }
}

impl System for DebugSystem {
    fn name(&self) -> &'static str {
        "debug"
    }

    fn classify(&self, _core: &Core) -> Option<Arc<dyn Classify<Body>>> {
        Some(Arc::new(HostedClassify::new(std::slice::from_ref(
            &self.svc,
        ))))
    }

    fn start<'a>(&'a self, ctx: &'a SystemCtx<'a>) -> BoxFuture<'a, Result<(), ServerError>> {
        Box::pin(async move {
            // It calls no other actor.
            self.hub.set_node(ctx.core.node.clone());
            let grant = service_grant(ctx.core, &[])?;
            let cfg = HostConfig::new(ctx.core.warden.clone(), grant);
            let addr = register(ctx.kernel, &ctx.core.node, self.svc.clone(), Arc::new(cfg))
                .map_err(|e| ServerError::start("the debug service", e))?;
            *lock(&self.running) = Some((Arc::downgrade(ctx.kernel), AddrPattern::exact(&addr)));
            // On by default (contract spec 8.5): one bounded buffer.
            *lock(&self.ring) = Some(self.hub.start_ring());
            Ok(())
        })
    }

    /// Unregisters the actor (its host config holds the kernel's router),
    /// stops the ring and lets go of the wire node and the gateway's streams.
    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if let Some(ring) = lock(&self.ring).take() {
                ring.abort();
            }
            if let Some((kernel, pattern)) = lock(&self.running).take()
                && let Some(kernel) = kernel.upgrade()
            {
                kernel.unregister(&pattern);
            }
            self.hub.set_wire(None);
            self.hub.set_streams(None);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use h7_kernel::{Grant, Hash, MsgId};

    fn a(s: &str) -> Address {
        s.parse().unwrap()
    }

    fn call(to: &str, method: &str) -> Envelope {
        let body = pb::common::Call {
            target: Some(pb::common::call::Target::Method(method.into())),
            args: Vec::new(),
        };
        Envelope::new(
            Kind::Call,
            a("h7://o/n/client/tui-1"),
            a(to),
            Bytes::from(body.encode_to_vec()),
        )
    }

    #[test]
    fn an_envelope_is_named_by_its_kind_and_target() {
        assert_eq!(
            name_of(&call("h7://o/n/svc/commands", "run")),
            "call commands.run"
        );
        let reply = Envelope::new(
            Kind::Reply,
            a("h7://o/n/svc/commands"),
            a("h7://o/n/client/tui-1"),
            Bytes::new(),
        );
        assert_eq!(name_of(&reply), "reply");
    }

    #[test]
    fn a_body_never_holds_a_grant_token() {
        let env = call("h7://o/n/svc/commands", "run")
            .with_grant(Grant::Token(Bytes::from_static(b"bearer-secret")));
        let mut dumper = Dumper::new(DumpOptions::default());
        let body = shape_body(&dumper.line(&env));
        assert!(!body.contains("bearer"), "{body}");
        assert!(!body.contains(&hex::encode(b"bearer-secret")), "{body}");
    }

    #[test]
    fn a_body_is_cut_to_the_limit() {
        let huge = format!(
            "{{\"kind\":\"call\",\"text\":\"{}\"}}",
            "x".repeat(4 * MAX_BODY)
        );
        let body = shape_body(&huge);
        assert!(body.len() <= MAX_BODY, "{}", body.len());
        assert!(serde_json::from_str::<serde_json::Value>(&body).is_ok());
    }

    #[test]
    fn a_log_line_names_its_level() {
        assert_eq!(log_level("2026-12-27T20:48:45.123Z  WARN h7: x"), "WARN");
        assert_eq!(log_level("    cause: the disk is full"), "");
    }

    #[test]
    fn the_log_tail_reads_only_whole_new_lines_and_restarts_after_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(LOG_FILE);
        std::fs::write(&path, "old\n").unwrap();
        let mut tail = LogTail::at_end(path.clone());
        assert!(tail.read_new().is_empty());
        std::fs::write(&path, "old\nnew\nhal").unwrap();
        assert_eq!(tail.read_new(), ["new"]);
        std::fs::write(&path, "old\nnew\nhalf\n").unwrap();
        assert_eq!(tail.read_new(), ["half"]);
        std::fs::write(&path, "rotated\n").unwrap();
        assert_eq!(tail.read_new(), ["rotated"]);
    }

    fn hub_in(dir: &tempfile::TempDir) -> Arc<DebugHub> {
        DebugHub::new(dir.path(), dir.path())
    }

    fn peer(addr: &Address) -> Peer {
        use h7_identity::{KeyKind, Keypair};
        Peer {
            kind: PeerKind::Client,
            addr: addr.clone(),
            node: a("h7://o/n"),
            key: Keypair::from_seed(KeyKind::Client, &[7; 32]).public(),
            ver: 1,
            features: Default::default(),
            offered: Default::default(),
        }
    }

    fn chunk_from_debug(to: &Address) -> Envelope {
        Envelope::new(
            Kind::StreamChunk,
            a("h7://o/n/svc/debug"),
            to.clone(),
            Bytes::new(),
        )
    }

    #[tokio::test]
    async fn a_stream_leaves_out_its_own_link_and_ends_when_it_goes_down() {
        let dir = tempfile::tempdir().unwrap();
        let hub = hub_in(&dir);
        let me = a("h7://o/n/client/tui-1-debug");
        let other = a("h7://o/n/client/tui-1");
        let mut reader = Reader::new(
            hub.subscribe(&me, Wants::default()),
            me.clone(),
            false,
            None,
        );
        let env = call("h7://o/n/svc/commands", "run");
        for peer in [me.clone(), other.clone()] {
            let env = env.clone();
            hub.publish(move || Event::Envelope {
                dir: TapDir::In,
                peer,
                link: 1,
                env: Box::new(env),
            });
        }
        hub.publish(|| Event::Unlink(me.clone(), 1));
        let first = reader.next().await.unwrap();
        assert_eq!(
            (first.kind.as_str(), first.client.as_str()),
            ("in", "h7://o/n/client/tui-1")
        );
        assert!(
            reader.next().await.is_none(),
            "the stream ends with its link"
        );
    }

    #[tokio::test]
    async fn a_stream_that_asks_for_its_own_link_gets_it() {
        let dir = tempfile::tempdir().unwrap();
        let hub = hub_in(&dir);
        let me = a("h7://o/n/client/tui-1-debug");
        let mut reader = Reader::new(hub.subscribe(&me, Wants::default()), me.clone(), true, None);
        let env = call("h7://o/n/svc/debug", "clients");
        hub.publish(|| Event::Envelope {
            dir: TapDir::In,
            peer: me.clone(),
            link: 4,
            env: Box::new(env),
        });
        hub.publish(|| Event::Unlink(me.clone(), 4));
        let first = reader.next().await.unwrap();
        assert_eq!(
            (first.client.as_str(), first.name.as_str(), first.link),
            ("h7://o/n/client/tui-1-debug", "call debug.clients", Some(4))
        );
        assert!(reader.next().await.is_none());
    }

    /// Two taps never feed each other: the chunks that carry records are
    /// never recorded, whoever gets them; a tapper's other envelopes are.
    #[tokio::test]
    async fn the_records_a_tap_gets_are_never_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let hub = hub_in(&dir);
        let (a_addr, b_addr) = (a("h7://o/n/client/a-debug"), a("h7://o/n/client/b-debug"));
        let mut reader_a = Reader::new(
            hub.subscribe(&a_addr, Wants::default()),
            a_addr.clone(),
            false,
            None,
        );
        let _reader_b = hub.subscribe(&b_addr, Wants::default());
        let tap = hub.peer_tap();
        tap(&peer(&b_addr), TapDir::Out, &chunk_from_debug(&b_addr));
        tap(
            &peer(&b_addr),
            TapDir::In,
            &call("h7://o/n/svc/debug", "clients"),
        );
        let first = reader_a.next().await.unwrap();
        assert_eq!(
            (first.client.as_str(), first.name.as_str()),
            ("h7://o/n/client/b-debug", "call debug.clients")
        );
    }

    #[tokio::test]
    async fn each_link_gets_the_next_number_and_records_name_it() {
        let dir = tempfile::tempdir().unwrap();
        let hub = hub_in(&dir);
        let me = a("h7://o/n/client/tui-1-debug");
        let tui = a("h7://o/n/client/tui-1");
        let mut reader = Reader::new(
            hub.subscribe(&me, Wants::default()),
            me.clone(),
            false,
            None,
        );
        let up = hub.link_up();
        up(&peer(&tui));
        hub.link_down(&peer(&tui));
        up(&peer(&tui));
        hub.peer_tap()(&peer(&tui), TapDir::In, &call("h7://o/n/thread/3", "send"));
        let mut got = Vec::new();
        for _ in 0..4 {
            let r = reader.next().await.unwrap();
            got.push((r.kind, r.link, r.thread));
        }
        assert_eq!(
            got,
            [
                ("link".to_string(), Some(1), None),
                ("unlink".to_string(), Some(1), None),
                ("link".to_string(), Some(2), None),
                (
                    "in".to_string(),
                    Some(2),
                    Some("h7://o/n/thread/3".to_string())
                ),
            ]
        );
    }

    #[test]
    fn a_thread_is_found_in_an_address_within_it() {
        assert_eq!(
            thread_of(&a("h7://o/n/thread/3/agent/x")).as_deref(),
            Some("h7://o/n/thread/3")
        );
        assert_eq!(thread_of(&a("h7://o/n/svc/threads")), None);
    }

    #[test]
    fn the_state_names_the_server_and_who_taps() {
        let dir = tempfile::tempdir().unwrap();
        let hub = hub_in(&dir);
        hub.set_node(a("h7://o/n"));
        let me = a("h7://o/n/client/tui-1-debug");
        let _sub = hub.subscribe(&me, Wants::default());
        let info = hub.server_info();
        assert_eq!(info.pid, std::process::id());
        assert_eq!(info.node, "h7://o/n");
        assert_eq!(info.tappers, ["h7://o/n/client/tui-1-debug"]);
        assert!(info.started > 0);
    }

    /// The only test here that sets the process-wide backend tap.
    #[tokio::test]
    async fn backend_lines_reach_only_the_streams_that_named_them() {
        let dir = tempfile::tempdir().unwrap();
        let hub = hub_in(&dir);
        let (a_addr, b_addr) = (a("h7://o/n/client/a-debug"), a("h7://o/n/client/b-debug"));
        let mut wants = Reader::new(
            hub.subscribe(&a_addr, Wants::of(&[BACKEND.to_string()])),
            a_addr.clone(),
            false,
            None,
        );
        let mut plain = Reader::new(
            hub.subscribe(&b_addr, Wants::default()),
            b_addr.clone(),
            false,
            None,
        );
        assert!(io_tap::on());
        io_tap::emit(
            Some(5),
            "/usr/bin/fake_claude",
            IoStream::Out,
            "{\"type\":\"result\"}\n",
        );
        let tui = a("h7://o/n/client/tui-1");
        hub.peer_tap()(
            &peer(&tui),
            TapDir::In,
            &call("h7://o/n/svc/commands", "run"),
        );
        let first = wants.next().await.unwrap();
        assert_eq!(
            (
                first.kind.as_str(),
                first.name.as_str(),
                first.body.as_str()
            ),
            ("backend_out", "fake_claude 5", "{\"type\":\"result\"}")
        );
        assert_eq!(plain.next().await.unwrap().kind, "in");
        drop(wants);
        assert!(!io_tap::on(), "the tap is off once no stream wants it");
    }

    /// The only test here that sets the process-wide plugin tap.
    #[tokio::test]
    async fn plugin_entries_reach_only_the_streams_that_named_them() {
        use h7_plugins_runtime::fault::Fault;
        let dir = tempfile::tempdir().unwrap();
        let hub = hub_in(&dir);
        hub.set_node(a("h7://o/n"));
        let (a_addr, b_addr) = (a("h7://o/n/client/a-debug"), a("h7://o/n/client/b-debug"));
        let mut wants = Reader::new(
            hub.subscribe(&a_addr, Wants::of(&[PLUGIN.to_string()])),
            a_addr.clone(),
            false,
            None,
        );
        let mut plain = Reader::new(
            hub.subscribe(&b_addr, Wants::default()),
            b_addr.clone(),
            false,
            None,
        );
        assert!(entry_tap::on());
        let took = Duration::from_micros(420);
        entry_tap::emit::<()>(
            "fake_motion",
            "event",
            "event",
            false,
            took,
            &Err(Fault::Error("boom".into())),
        );
        let tui = a("h7://o/n/client/tui-1");
        hub.peer_tap()(
            &peer(&tui),
            TapDir::In,
            &call("h7://o/n/svc/commands", "run"),
        );
        let first = wants.next().await.unwrap();
        assert_eq!(
            (
                first.kind.as_str(),
                first.client.as_str(),
                first.name.as_str()
            ),
            ("plugin", "h7://o/n/plugin/fake_motion", "fake_motion event")
        );
        let body: serde_json::Value = serde_json::from_str(&first.body).unwrap();
        assert_eq!(
            (
                body["us"].as_u64(),
                body["outcome"].as_str(),
                body["fault"].as_str()
            ),
            (Some(420), Some("error"), Some("boom"))
        );
        assert_eq!(plain.next().await.unwrap().kind, "in");

        // The plugin's letters come too, with the refusal (contract spec 8.5).
        assert!(
            route::route_tap_on(),
            "the route tap is on with a plugin stream"
        );
        let read = pb::common::Call {
            target: Some(pb::common::call::Target::Method("read".into())),
            args: Vec::new(),
        };
        let letter = Envelope::new(
            Kind::Call,
            a("h7://o/n/plugin/fake_motion"),
            a("h7://o/n/svc/files"),
            Body::wire(read.encode_to_vec()),
        );
        let done = hub.route_sink()(&letter).expect("a plugin's letter is seen");
        let refusal = SendError::Refused {
            code: codes::TOOL_NOT_GRANTED.as_str(),
            message: "files:read is not granted".into(),
        };
        done(Err(&refusal));
        let out = loop {
            let r = wants.next().await.unwrap();
            if r.kind == PLUGIN_OUT {
                break r;
            }
        };
        assert_eq!(
            (out.client.as_str(), out.name.as_str()),
            ("h7://o/n/plugin/fake_motion", "call files.read")
        );
        let body: serde_json::Value = serde_json::from_str(&out.body).unwrap();
        assert_eq!(body["refused"]["code"], codes::TOOL_NOT_GRANTED.as_str());
        let not_a_plugins = Envelope::new(
            Kind::Call,
            a("h7://o/n/client/tui-1"),
            a("h7://o/n/svc/files"),
            Body::wire(Vec::new()),
        );
        assert!(hub.route_sink()(&not_a_plugins).is_none());

        drop(wants);
        assert!(!entry_tap::on(), "the tap is off once no stream wants it");
        assert!(!route::route_tap_on(), "the route tap too");
    }

    #[test]
    fn a_program_is_named_by_its_file() {
        assert_eq!(program_name("/usr/bin/claude"), "claude");
        assert_eq!(program_name("C:\\bin\\codex.exe"), "codex");
    }

    fn gateway_item(event: pb::gateway::ServerEvent) -> Envelope {
        let reply = pb::common::Reply {
            result: Some(pb::common::reply::Result::Ok(event.encode_to_vec())),
            taint: 0,
        };
        let open = call("h7://o/n/gateway/main", "tree");
        Envelope::new(
            Kind::StreamChunk,
            a("h7://o/n/gateway/main"),
            a("h7://o/n/client/tui-1"),
            Bytes::from(reply.encode_to_vec()),
        )
        .caused_by(open.id)
    }

    fn text(s: &str) -> pb::tree::Value {
        pb::tree::Value {
            text: Some(s.into()),
            ..Default::default()
        }
    }

    fn set(node: &str, ty: &str, prop: u32, value: Option<pb::tree::Value>) -> pb::gateway::Delta {
        pb::gateway::Delta {
            set: Some(pb::gateway::PropDelta {
                node: node.into(),
                node_type: ty.into(),
                prop,
                value,
                ..Default::default()
            }),
            removed: None,
        }
    }

    fn tree_item(deltas: Vec<pb::gateway::Delta>) -> Envelope {
        gateway_item(pb::gateway::ServerEvent {
            tree: Some(pb::gateway::TreeBatch {
                live: true,
                deltas,
                ..Default::default()
            }),
            ..Default::default()
        })
    }

    /// The tap usually starts after the window opened its tree stream, so
    /// the chunk is read from what it carries, not from its open.
    #[tokio::test]
    async fn a_tree_batch_reads_by_address_and_property_name() {
        let dir = tempfile::tempdir().unwrap();
        let hub = hub_in(&dir);
        let me = a("h7://o/n/client/tui-1-debug");
        let mut reader = Reader::new(
            hub.subscribe(&me, Wants::default()),
            me.clone(),
            false,
            None,
        );
        let env = tree_item(vec![
            set("h7://o/n/thread/3", "Thread", 2, Some(text("running"))),
            set(
                "h7://o/n/thread/3",
                "Thread",
                1,
                Some(text("fix the build")),
            ),
            set("h7://o/n/thread/3", "Thread", 10, None),
            pb::gateway::Delta {
                set: None,
                removed: Some(pb::gateway::Removed {
                    node: "h7://o/n/thread/4".into(),
                    node_type: "Thread".into(),
                }),
            },
        ]);
        hub.publish(|| Event::Envelope {
            dir: TapDir::Out,
            peer: a("h7://o/n/client/tui-1"),
            link: 1,
            env: Box::new(env),
        });
        let r = reader.next().await.unwrap();
        assert_eq!(r.name, "stream_chunk gateway.tree");
        let body: serde_json::Value = serde_json::from_str(&r.body).unwrap();
        assert!(!body["payload"]["body"].is_null(), "{body}");
        let tree = &body["tree"];
        assert_eq!(tree["live"], true);
        let changes = tree["changes"].as_array().unwrap();
        assert_eq!(changes.len(), 2, "{tree}");
        assert_eq!(changes[0]["node"], "h7://o/n/thread/3");
        assert_eq!(changes[0]["type"], "Thread");
        assert_eq!(changes[0]["set"]["status"], "running");
        assert_eq!(changes[0]["set"]["title"], "fix the build");
        assert!(changes[0]["set"]["model"].is_null());
        assert!(
            changes[0]["set"].get("model").is_some(),
            "a cleared prop shows"
        );
        assert_eq!(changes[1]["node"], "h7://o/n/thread/4");
        assert_eq!(changes[1]["removed"], true);
    }

    #[test]
    fn a_property_the_schema_does_not_name_prints_its_number() {
        let batch = pb::gateway::TreeBatch {
            deltas: vec![set("h7://o/n/x/1", "NoSuchNode", 99, Some(text("v")))],
            ..Default::default()
        };
        let view = tree_view(&batch, node_types().ok().as_ref());
        assert_eq!(view["changes"][0]["set"]["#99"], "v", "{view}");
    }

    #[test]
    fn a_value_prints_as_plain_json() {
        let list = pb::tree::Value {
            items: Some(pb::tree::ValueList {
                items: vec![
                    pb::tree::Value {
                        uint: Some(7),
                        ..Default::default()
                    },
                    pb::tree::Value {
                        flag: Some(true),
                        ..Default::default()
                    },
                    pb::tree::Value {
                        raw: Some(vec![0xab]),
                        ..Default::default()
                    },
                ],
            }),
            ..Default::default()
        };
        assert_eq!(value_json(&list), serde_json::json!([7, true, "ab"]));
        assert!(value_json(&pb::tree::Value::default()).is_null());
    }

    #[test]
    fn a_big_tree_batch_keeps_its_first_changes_and_counts_the_rest() {
        let deltas: Vec<_> = (0..4000)
            .map(|i| {
                set(
                    &format!("h7://o/n/thread/{i}"),
                    "Thread",
                    1,
                    Some(text(&"t".repeat(40))),
                )
            })
            .collect();
        let env = tree_item(deltas);
        let batch = server_event(&env).and_then(|e| e.tree).unwrap();
        let tree = tree_view(&batch, node_types().ok().as_ref());
        let mut dumper = Dumper::new(DumpOptions::default());
        let body = shape_record(&dumper.line(&env), Some(tree));
        assert!(body.len() <= MAX_BODY, "{}", body.len());
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        let kept = v["tree"]["changes"].as_array().unwrap().len();
        assert!(kept > 0, "{v}");
        assert_eq!(kept as u64 + v["tree"]["more"].as_u64().unwrap(), 4000);
        assert_eq!(v["tree"]["changes"][0]["node"], "h7://o/n/thread/0");
    }

    /// An attach stream opened before the tap: its first item still hides
    /// the grant and shows the rest, and its intents and failures show.
    #[test]
    fn an_attach_item_never_shows_its_grant_but_a_failure_shows() {
        let secret = b"bearer-secret".to_vec();
        let info = gateway_item(pb::gateway::ServerEvent {
            attach: Some(pb::gateway::AttachInfo {
                grant: secret.clone(),
                ..Default::default()
            }),
            ..Default::default()
        });
        let mut dumper = Dumper::new(DumpOptions::default());
        let body = shape_body(&dumper.line(&info));
        assert!(!body.contains(&hex::encode(&secret)), "{body}");
        assert!(body.contains("\"grant\":\"[secret]\""), "{body}");
        assert_eq!(name_of(&info), "stream_chunk gateway.attach");
        let intent = gateway_item(pb::gateway::ServerEvent {
            intent: Some(pb::intents::Intent {
                id: "intent-7".into(),
                ..Default::default()
            }),
            ..Default::default()
        });
        let body = shape_body(&dumper.line(&intent));
        assert!(body.contains("intent-7"), "{body}");
        assert_eq!(name_of(&intent), "stream_chunk gateway.intent");
        let failure = gateway_item(pb::gateway::ServerEvent {
            failure: Some(pb::gateway::Failure {
                code: "h7/gateway_not_granted".into(),
                ..Default::default()
            }),
            ..Default::default()
        });
        let body = shape_body(&dumper.line(&failure));
        assert!(body.contains("h7/gateway_not_granted"), "{body}");
        assert_eq!(name_of(&failure), "stream_chunk gateway.failure");
    }

    /// A chunk read mid-stream names the stream the gateway says it is on;
    /// a log page shows each entry's cause, the request `--cause` follows.
    #[tokio::test]
    async fn a_chunk_read_mid_stream_names_its_stream_and_its_causes() {
        let dir = tempfile::tempdir().unwrap();
        let hub = hub_in(&dir);
        let book = Arc::new(StreamBook::default());
        hub.set_streams(Some(book.clone()));
        let me = a("h7://o/n/client/tui-1-debug");
        let mut reader = Reader::new(
            hub.subscribe(&me, Wants::default()),
            me.clone(),
            false,
            None,
        );
        let request = MsgId::generate();
        let entry = LogEntry {
            seq: 4,
            prev_hash: Hash::of(b"before"),
            time_ms: 9,
            cause: Some(request),
            actor: a("h7://o/n/thread/3"),
            kind: "thread.message".into(),
            taint: 0,
            payload: Bytes::from_static(b"hi"),
        };
        let env = gateway_item(pb::gateway::ServerEvent {
            log: Some(pb::gateway::LogBatch {
                thread: "h7://o/n/thread/3".into(),
                entries: vec![entry.encode_to_vec()],
                live: true,
                ..Default::default()
            }),
            ..Default::default()
        });
        let tui = a("h7://o/n/client/tui-1");
        let stream = OpenStream {
            kind: "log",
            target: "h7://o/n/thread/3".into(),
            client_version: None,
        };
        book.open(&tui, env.cause.unwrap(), stream);
        hub.publish(|| Event::Envelope {
            dir: TapDir::Out,
            peer: tui.clone(),
            link: 1,
            env: Box::new(env),
        });
        let r = reader.next().await.unwrap();
        assert_eq!(r.name, "stream_chunk gateway.log");
        let body: serde_json::Value = serde_json::from_str(&r.body).unwrap();
        assert_eq!(body["stream"]["kind"], "log", "{body}");
        assert_eq!(body["stream"]["target"], "h7://o/n/thread/3");
        let first = &body["log"]["entries"][0];
        assert_eq!(first["cause"], request.to_string(), "{body}");
        assert_eq!(
            (first["seq"].as_u64(), first["bytes"].as_u64()),
            (Some(4), Some(2))
        );
    }

    /// A plugin's UI tree prints as its components, its slot by name.
    #[test]
    fn a_plugin_ui_tree_prints_decoded() {
        let node = pb::plugins::UiNode {
            text: "hello from the plugin".into(),
            ..Default::default()
        };
        let nodes = pb::tree::Value {
            items: Some(pb::tree::ValueList {
                items: vec![pb::tree::Value {
                    raw: Some(node.encode_to_vec()),
                    ..Default::default()
                }],
            }),
            ..Default::default()
        };
        let slot = pb::tree::Value {
            int: Some(2),
            ..Default::default()
        };
        let mount = "h7://o/n/plugin/notes/ui/main";
        let batch = pb::gateway::TreeBatch {
            deltas: vec![
                set(mount, "Mount", 1, Some(slot)),
                set(mount, "Mount", 7, Some(nodes)),
            ],
            ..Default::default()
        };
        let json = Json::services().ok();
        let view = tree_view_typed(&batch, node_types().ok().as_ref(), json.as_ref());
        let props = &view["changes"][0]["set"];
        assert_eq!(props["slot"], "sidebar", "{view}");
        assert_eq!(props["nodes"][0]["text"], "hello from the plugin", "{view}");
        // Without the schema, the bytes as hex, as before.
        let plain = tree_view(&batch, node_types().ok().as_ref());
        assert!(
            plain["changes"][0]["set"]["nodes"][0].is_string(),
            "{plain}"
        );
    }

    /// The ring's reader as `start_ring` runs it, without the plugin taps:
    /// those are process-wide, and another test here sets them.
    #[tokio::test]
    async fn the_ring_keeps_every_links_records_and_is_no_tapper() {
        let dir = tempfile::tempdir().unwrap();
        let hub = hub_in(&dir);
        hub.set_node(a("h7://o/n"));
        let mut reader = Reader::ring(hub.join(None, Wants::default()));
        assert!(hub.server_info().tappers.is_empty());
        let debug = a("h7://o/n/client/tui-1-debug");
        let window = a("h7://o/n/client/tui-1");
        for peer in [debug.clone(), window.clone()] {
            hub.publish(move || Event::Envelope {
                dir: TapDir::In,
                peer,
                link: 1,
                env: Box::new(call("h7://o/n/svc/commands", "run")),
            });
        }
        hub.publish(|| Event::Unlink(debug.clone(), 1));
        for _ in 0..3 {
            let r = reader.next().await.unwrap();
            lock(&hub.ring).push(r, now_ms());
        }
        let (ring, kept) = hub.replay(0);
        assert_eq!(ring.records, 3);
        assert!(ring.from.is_some());
        let kinds: Vec<_> = kept.iter().map(|r| r.kind.as_str()).collect();
        assert_eq!(kinds, ["in", "in", "unlink"]);
        // A caller gets every link's records but its own, unless it asks.
        let mine = |include_self| {
            kept.iter()
                .filter(|r| replayed(r, Wants::default(), &debug, include_self))
                .count()
        };
        assert_eq!(mine(false), 1);
        assert_eq!(mine(true), 3);
    }

    #[test]
    fn a_replay_gives_plugin_records_only_when_named() {
        let me = a("h7://o/n/client/tui-1-debug");
        let entry = record(
            0,
            PLUGIN,
            "h7://o/n/plugin/notes".into(),
            "notes run".into(),
            "{}".into(),
        );
        assert!(!replayed(&entry, Wants::default(), &me, false));
        let named = Wants::of(&[PLUGIN.to_string()]);
        assert!(replayed(&entry, named, &me, false));
    }

    #[test]
    fn nothing_is_built_while_nobody_taps() {
        let dir = tempfile::tempdir().unwrap();
        let hub = hub_in(&dir);
        hub.publish(|| panic!("built an event with no reader"));
    }
}
