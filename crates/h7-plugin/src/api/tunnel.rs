//! `h7.tunnel.*`: AgentTunnel for plugins (send, ask, reply, the plugin's own inbox through `on`
//! and `recv`, inboxes, threads, watching traffic, tightening a session's policy) and the
//! mailbox boxes `@h7/mailbox` keeps its inboxes in.
//!
//! A plugin sends as `plugin:<name>`. Its message carries hop 0, except while it handles an
//! envelope E (an `on` handler, or after `recv` returned E on that Luau thread): then it carries
//! `E.hop + 1`, so a plugin that answers agents counts in their chain. The host keeps the causal
//! hop per Luau thread, as `h7.plugins.call` keeps its depth.
//!
//! Waiting (`ask`, `recv`, the `on` pump) never polls: the router answers an ask through a
//! channel, and inbox waits follow the store's change counter. Messages to the plugin that arrive
//! while no `on` handler is registered wait in the persisted inbox and go to the next handler (or
//! `recv`), oldest first, so they outlive a reload.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use h7_protocol::plugin::{MemoryScope, SessionAccess};
use h7_protocol::tunnel::{AcceptPolicy, Envelope, MessageKind, StoredEnvelope};
use h7_server::tunnel::{Address, Deliver, OnDone, Outgoing, Tunnel, TunnelError};
use mlua::thread::ThreadStatus;
use mlua::{Function, Lua, Table, Thread, Value, WeakLua};
use tokio::sync::broadcast::error::RecvError;

use super::sessions::{field, no_server, options, text_arg, whole_number};
use super::system::fire_with;
use super::{ApiContext, host_async_reply, host_fn};
use crate::convert::from_lua;
use crate::error::{ErrorCode, HostError};
use crate::limits::{SESSION_SENDS_PER_MINUTE, TUNNEL_HANDLER_BUDGET};
use crate::link::AbortOnDrop;

use crate::prelude::reply;

pub(crate) const FEATURES: &[&str] = &["tunnel"];

/// `ask`'s default and longest wait.
const ASK_DEFAULT: Duration = Duration::from_secs(600);
const ASK_MAX: Duration = Duration::from_secs(1800);
/// `recv`'s default and longest wait (the mailbox's `wait` allows 4 hours).
const RECV_DEFAULT: Duration = Duration::from_secs(60);
const RECV_MAX: Duration = Duration::from_secs(4 * 3600);
/// The most `inbox` returns in one call.
const INBOX_MAX: usize = 200;
/// How long the `on` pump waits in one go before it looks again (no message is missed).
const PUMP_WAIT: Duration = Duration::from_secs(3600);

/// What `h7.tunnel` keeps for one plugin state.
#[derive(Default)]
pub struct TunnelState {
    /// The causal hop of each Luau thread that handles an envelope (finished ones swept).
    causes: RefCell<Vec<(Thread, u32)>>,
    /// The pump of the `on` handler, if one is registered.
    on: RefCell<Option<tokio::task::AbortHandle>>,
    /// The pumps of `watch` handlers.
    watches: RefCell<Vec<tokio::task::AbortHandle>>,
}

impl Drop for TunnelState {
    fn drop(&mut self) {
        if let Some(pump) = self.on.get_mut().take() {
            pump.abort();
        }
        for pump in self.watches.get_mut().drain(..) {
            pump.abort();
        }
    }
}

impl TunnelState {
    /// Forgets the threads that are no longer live. Runs before every call into Luau
    /// (`prelude::invoke`), as `PeerState::sweep` does: mlua recycles a finished coroutine for
    /// the next call, which must not inherit the hop of the envelope it handled before.
    pub(crate) fn sweep_finished(&self) {
        if let Ok(mut causes) = self.causes.try_borrow_mut()
            && !causes.is_empty()
        {
            Self::sweep(&mut causes);
        }
    }

    fn sweep(causes: &mut Vec<(Thread, u32)>) {
        causes.retain(|(t, _)| {
            matches!(
                t.status(),
                ThreadStatus::Resumable | ThreadStatus::Running | ThreadStatus::Normal
            )
        });
    }

    fn enter(&self, thread: Thread, hop: u32) {
        let Ok(mut causes) = self.causes.try_borrow_mut() else {
            return;
        };
        Self::sweep(&mut causes);
        match causes.iter_mut().find(|(t, _)| *t == thread) {
            Some(entry) => entry.1 = hop,
            None => causes.push((thread, hop)),
        }
    }

    /// The hop a message sent from `thread` carries.
    fn hop_of(&self, thread: &Thread) -> u32 {
        self.causes
            .try_borrow()
            .ok()
            .and_then(|causes| {
                causes
                    .iter()
                    .find(|(t, _)| t == thread)
                    .map(|(_, hop)| hop + 1)
            })
            .unwrap_or(0)
    }
}

/// What a plugin sees of a tunnel failure.
pub(crate) fn tunnel_error(error: TunnelError) -> HostError {
    let code = match &error {
        TunnelError::NotFound(_) => ErrorCode::NotFound,
        TunnelError::Exited(_) => ErrorCode::Exited,
        TunnelError::Limit(_) => ErrorCode::Limit,
        TunnelError::Timeout(_) | TunnelError::Expired(_) => ErrorCode::Timeout,
        TunnelError::Refused(_) => ErrorCode::Refused,
        TunnelError::Deadlock(_) => ErrorCode::Deadlock,
        TunnelError::Invalid(_) => ErrorCode::InvalidArgument,
        TunnelError::ShuttingDown => ErrorCode::Internal,
    };
    HostError::new(code, error.to_string())
}

fn tunnel_of(cx: &ApiContext) -> Result<(Arc<Tunnel>, tokio::runtime::Handle), HostError> {
    let link = cx.link.as_ref().ok_or_else(no_server)?;
    let tunnel = link.actions.tunnel().ok_or_else(no_server)?;
    Ok((tunnel, link.runtime.clone()))
}

fn me(cx: &ApiContext) -> String {
    format!("plugin:{}", cx.name)
}

/// Runs `job` on the server runtime and waits for it.
async fn on_runtime<T: Send + 'static>(
    runtime: &tokio::runtime::Handle,
    job: impl std::future::Future<Output = Result<T, TunnelError>> + Send + 'static,
) -> Result<T, HostError> {
    match AbortOnDrop(runtime.spawn(job)).await {
        Ok(result) => result.map_err(tunnel_error),
        Err(error) => Err(HostError::new(ErrorCode::Internal, error.to_string())),
    }
}

/// The memory grant a box needs: its first segment names the scope.
fn box_scope(path: &str) -> Option<MemoryScope> {
    let scope = path.split('/').next()?;
    if scope == "global" {
        Some(MemoryScope::Global)
    } else if scope.starts_with("project-") {
        Some(MemoryScope::Project)
    } else if scope.starts_with("session-") {
        Some(MemoryScope::Session)
    } else {
        None
    }
}

fn check_box(cx: &ApiContext, path: &str) -> Result<(), HostError> {
    let scope = box_scope(path).ok_or_else(|| {
        HostError::invalid_argument(format!(
            "box:{path}: a box's first part is global, project-<id> or session-<id>"
        ))
    })?;
    cx.grants.memory(scope)
}

/// May this plugin send to `to`?
fn check_target(cx: &ApiContext, to: &str) -> Result<(), HostError> {
    match Address::parse(to).map_err(tunnel_error)? {
        Address::Session(_) | Address::Role(_) => cx.grants.sessions(SessionAccess::Drive),
        Address::Plugin(name) if name == cx.name => Ok(()),
        Address::Plugin(name) => cx.grants.peer(&name),
        Address::Box(path) => check_box(cx, &path),
        Address::User => Ok(()),
    }
}

/// May this plugin read the inbox of `address`?
fn check_inbox(cx: &ApiContext, address: &str) -> Result<(), HostError> {
    match Address::parse(address).map_err(tunnel_error)? {
        Address::Plugin(name) if name == cx.name => Ok(()),
        Address::Session(_) => cx.grants.sessions(SessionAccess::Read),
        Address::Box(path) => check_box(cx, &path),
        _ => Err(HostError::new(
            ErrorCode::PermissionDenied,
            format!(
                "h7.tunnel: plugin {} may not read the inbox of {address}",
                cx.name
            ),
        )),
    }
}

/// Counts a send against the plugin's rate (shared with `h7.sessions`).
fn rate_check(cx: &ApiContext) -> Result<(), HostError> {
    let now = std::time::Instant::now();
    let mut log = cx.sends.borrow_mut();
    while log
        .front()
        .is_some_and(|at| now.duration_since(*at) >= Duration::from_secs(60))
    {
        log.pop_front();
    }
    if log.len() >= SESSION_SENDS_PER_MINUTE {
        return Err(HostError::new(
            ErrorCode::Limit,
            format!("at most {SESSION_SENDS_PER_MINUTE} sends per minute"),
        ));
    }
    log.push_back(now);
    Ok(())
}

fn optional_text(
    opts: &Option<Table>,
    name: &str,
    call: &str,
) -> Result<Option<String>, HostError> {
    match field(opts, name) {
        Value::Nil => Ok(None),
        other => text_arg(&other, &format!("{call}: opts.{name}")).map(Some),
    }
}

fn optional_json(
    lua: &Lua,
    opts: &Option<Table>,
    name: &str,
) -> Result<Option<serde_json::Value>, HostError> {
    match field(opts, name) {
        Value::Nil => Ok(None),
        other => from_lua::<serde_json::Value>(lua, other)
            .map(Some)
            .map_err(|e| HostError::invalid_argument(format!("h7.tunnel: opts.{name}: {e}"))),
    }
}

fn millis(
    opts: &Option<Table>,
    name: &str,
    default: Duration,
    max: Duration,
) -> Result<Duration, HostError> {
    match field(opts, name) {
        Value::Nil => Ok(default),
        other => whole_number(&other)
            .filter(|ms| *ms >= 1 && u128::from(*ms) <= max.as_millis())
            .map(Duration::from_millis)
            .ok_or_else(|| {
                HostError::invalid_argument(format!(
                    "h7.tunnel: opts.{name} is whole milliseconds from 1 to {}",
                    max.as_millis()
                ))
            }),
    }
}

/// A JSON value as a Luau value, every table of it read-only.
pub(crate) struct Frozen(pub serde_json::Value);

impl mlua::IntoLua for Frozen {
    fn into_lua(self, lua: &Lua) -> mlua::Result<Value> {
        let value = crate::convert::to_lua(lua, &self.0)?;
        freeze(&value)?;
        Ok(value)
    }
}

fn freeze(value: &Value) -> mlua::Result<()> {
    if let Value::Table(table) = value {
        for pair in table.clone().pairs::<Value, Value>() {
            let (_, v) = pair?;
            freeze(&v)?;
        }
        table.set_readonly(true);
    }
    Ok(())
}

fn envelope_json(envelope: &Envelope) -> serde_json::Value {
    serde_json::to_value(envelope).unwrap_or(serde_json::Value::Null)
}

fn stored_json(stored: &StoredEnvelope) -> serde_json::Value {
    let mut value = envelope_json(&stored.envelope);
    if let serde_json::Value::Object(map) = &mut value {
        map.insert("read".into(), stored.read.into());
        map.insert("answered".into(), stored.answered.into());
    }
    value
}

/// A short stable id of a project root, for its mailbox boxes.
fn root_id(root: &std::path::Path) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in root.to_string_lossy().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn rank(policy: AcceptPolicy) -> u8 {
    match policy {
        AcceptPolicy::Open => 0,
        AcceptPolicy::Ask => 1,
        AcceptPolicy::Closed => 2,
    }
}

/// What a message filter of `recv` keeps.
#[derive(Clone, Default)]
struct Filter {
    from: Option<String>,
    correlation: Option<String>,
    kind: Option<MessageKind>,
}

impl Filter {
    fn keeps(&self, envelope: &Envelope) -> bool {
        self.from.as_ref().is_none_or(|f| *f == envelope.from)
            && self
                .correlation
                .as_ref()
                .is_none_or(|c| *c == envelope.correlation)
            && self.kind.is_none_or(|k| k == envelope.kind)
    }
}

fn kind_arg(text: &str) -> Result<MessageKind, HostError> {
    serde_json::from_value(serde_json::Value::String(text.to_owned()))
        .ok()
        .filter(|k| *k != MessageKind::Unknown)
        .ok_or_else(|| HostError::invalid_argument(format!("h7.tunnel: no message kind '{text}'")))
}

/// Calls the `on` handler with each message to this plugin, in order.
async fn on_pump(cx: Rc<ApiContext>, weak: WeakLua, handler: Function) {
    let Ok((tunnel, runtime)) = tunnel_of(&cx) else {
        return;
    };
    let address = me(&cx);
    loop {
        // A handler registered by init.luau gets messages once the load has finished.
        while cx.registry.borrow().open {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let (t, a) = (Arc::clone(&tunnel), address.clone());
        let next = on_runtime(&runtime, async move {
            Ok(t.recv(&a, PUMP_WAIT, |_| true).await)
        })
        .await;
        let envelope = match next {
            Ok(Some(envelope)) => envelope,
            Ok(None) => continue,
            Err(_) => return,
        };
        let value = envelope_json(&envelope);
        let alive = fire_with(&cx, &weak, &handler, TUNNEL_HANDLER_BUDGET, move |lua| {
            Ok(mlua::MultiValue::from_vec(vec![crate::convert::to_lua(
                lua, &value,
            )?]))
        })
        .await;
        if !alive {
            return;
        }
    }
}

/// Calls a `watch` handler with every tunnel movement.
async fn watch_pump(cx: Rc<ApiContext>, weak: WeakLua, handler: Function, tunnel: Arc<Tunnel>) {
    let mut activity = tunnel.activity();
    drop(tunnel);
    loop {
        let moved = match activity.recv().await {
            Ok(moved) => moved,
            Err(RecvError::Lagged(_)) => continue,
            Err(RecvError::Closed) => return,
        };
        while cx.registry.borrow().open {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let value = serde_json::to_value(&moved).unwrap_or(serde_json::Value::Null);
        let alive = fire_with(&cx, &weak, &handler, TUNNEL_HANDLER_BUDGET, move |lua| {
            Ok(mlua::MultiValue::from_vec(vec![crate::convert::to_lua(
                lua, &value,
            )?]))
        })
        .await;
        if !alive {
            return;
        }
    }
}

pub(super) fn install(lua: &Lua, raw: &Table, cx: &Rc<ApiContext>) -> mlua::Result<()> {
    let c = Rc::clone(cx);
    raw.set(
        "tunnel_enter",
        host_fn(lua, move |lua, hop: Value| {
            if let Some(hop) = whole_number(&hop).and_then(|h| u32::try_from(h).ok()) {
                c.ext.tunnel.enter(super::running_thread(lua), hop);
            }
            reply(lua, Ok::<(), HostError>(()))
        })?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "tunnel_send",
        host_async_reply(lua, move |lua, (to, body, opts): (Value, Value, Value)| {
            let prepared = (|| {
                let to = text_arg(&to, "h7.tunnel.send(to, body, opts): to")?;
                let body = text_arg(&body, "h7.tunnel.send(to, body, opts): body")?;
                let opts = options(&opts, "h7.tunnel.send")?;
                check_target(&c, &to)?;
                let from = match optional_text(&opts, "from", "h7.tunnel.send")? {
                    // On behalf of a session, as sessions.send { from } does.
                    Some(session) => {
                        c.grants.sessions(SessionAccess::Drive)?;
                        format!("session:{}", session.trim_start_matches("session:"))
                    }
                    None => me(&c),
                };
                let mut outgoing = Outgoing::new(from, to, body);
                outgoing.subject = optional_text(&opts, "subject", "h7.tunnel.send")?;
                outgoing.reply_to = optional_text(&opts, "reply_to", "h7.tunnel.send")?;
                outgoing.data = optional_json(lua, &opts, "data")?;
                if let Some(deliver) = optional_text(&opts, "deliver", "h7.tunnel.send")? {
                    outgoing.deliver = Deliver::parse(&deliver).ok_or_else(|| {
                        HostError::invalid_argument("h7.tunnel.send: opts.deliver is turn or inbox")
                    })?;
                }
                if let Some(on_done) = optional_text(&opts, "on_done", "h7.tunnel.send")? {
                    outgoing.on_done = OnDone::parse(&on_done).ok_or_else(|| {
                        HostError::invalid_argument(
                            "h7.tunnel.send: opts.on_done is inbox, wake or none",
                        )
                    })?;
                }
                outgoing.hop = Some(c.ext.tunnel.hop_of(&super::running_thread(lua)));
                // A mailbox post wakes no agent: it is not counted.
                if !outgoing.to.starts_with("box:") {
                    rate_check(&c)?;
                }
                Ok((outgoing, tunnel_of(&c)?))
            })();
            async move {
                let (outgoing, (tunnel, runtime)) = prepared?;
                let sent = on_runtime(&runtime, async move { tunnel.send(outgoing).await }).await?;
                Ok(sent.id)
            }
        })?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "tunnel_ask",
        host_async_reply(lua, move |lua, (to, body, opts): (Value, Value, Value)| {
            let prepared = (|| {
                let to = text_arg(&to, "h7.tunnel.ask(to, body, opts): to")?;
                let body = text_arg(&body, "h7.tunnel.ask(to, body, opts): body")?;
                let opts = options(&opts, "h7.tunnel.ask")?;
                check_target(&c, &to)?;
                let mut outgoing = Outgoing::new(me(&c), to, body);
                outgoing.subject = optional_text(&opts, "subject", "h7.tunnel.ask")?;
                outgoing.data = optional_json(lua, &opts, "data")?;
                outgoing.hop = Some(c.ext.tunnel.hop_of(&super::running_thread(lua)));
                let timeout = millis(&opts, "timeout", ASK_DEFAULT, ASK_MAX)?;
                rate_check(&c)?;
                Ok((outgoing, timeout, tunnel_of(&c)?))
            })();
            async move {
                let (outgoing, timeout, (tunnel, runtime)) = prepared?;
                let answer =
                    on_runtime(&runtime, async move { tunnel.ask(outgoing, timeout).await })
                        .await?;
                Ok(Frozen(envelope_json(&answer)))
            }
        })?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "tunnel_reply",
        host_async_reply(lua, move |lua, (id, body, opts): (Value, Value, Value)| {
            let prepared = (|| {
                let id = text_arg(&id, "h7.tunnel.reply(id, body, opts): id")?;
                let body = text_arg(&body, "h7.tunnel.reply(id, body, opts): body")?;
                let opts = options(&opts, "h7.tunnel.reply")?;
                let mut outgoing = Outgoing::new(me(&c), String::new(), body);
                outgoing.data = optional_json(lua, &opts, "data")?;
                outgoing.hop = Some(c.ext.tunnel.hop_of(&super::running_thread(lua)));
                rate_check(&c)?;
                Ok((id, outgoing, tunnel_of(&c)?))
            })();
            async move {
                let (id, outgoing, (tunnel, runtime)) = prepared?;
                let sent = on_runtime(
                    &runtime,
                    async move { tunnel.reply(outgoing, &id, false).await },
                )
                .await?;
                Ok(sent.id)
            }
        })?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "tunnel_inbox",
        host_fn(lua, move |lua, opts: Value| {
            let result = (|| {
                let opts = options(&opts, "h7.tunnel.inbox")?;
                let address =
                    optional_text(&opts, "address", "h7.tunnel.inbox")?.unwrap_or_else(|| me(&c));
                check_inbox(&c, &address)?;
                let unread = matches!(field(&opts, "unread"), Value::Boolean(true));
                let mark_read = !matches!(field(&opts, "mark_read"), Value::Boolean(false));
                let limit = match field(&opts, "limit") {
                    Value::Nil => INBOX_MAX,
                    other => whole_number(&other)
                        .and_then(|n| usize::try_from(n).ok())
                        .filter(|n| (1..=INBOX_MAX).contains(n))
                        .ok_or_else(|| {
                            HostError::invalid_argument(
                                "h7.tunnel.inbox: opts.limit is a whole number from 1 to 200",
                            )
                        })?,
                };
                let (tunnel, _) = tunnel_of(&c)?;
                let list = tunnel
                    .inbox(&address, unread, limit, mark_read)
                    .map_err(tunnel_error)?;
                let values: Vec<serde_json::Value> = list.iter().map(stored_json).collect();
                Ok(Frozen(serde_json::Value::Array(values)))
            })();
            reply(lua, result)
        })?,
    )?;

    // Mailbox `take`: removes the first `n` messages of a box.
    let c = Rc::clone(cx);
    raw.set(
        "tunnel_take",
        host_fn(lua, move |lua, (address, n): (Value, Value)| {
            let result = (|| {
                let address = text_arg(&address, "h7.tunnel: the box")?;
                let Address::Box(path) = Address::parse(&address).map_err(tunnel_error)? else {
                    return Err(HostError::invalid_argument(
                        "h7.tunnel: only a box's messages are taken",
                    ));
                };
                check_box(&c, &path)?;
                let mut left = match n {
                    Value::Nil => usize::MAX,
                    other => whole_number(&other)
                        .and_then(|n| usize::try_from(n).ok())
                        .unwrap_or(usize::MAX),
                };
                let (tunnel, _) = tunnel_of(&c)?;
                let taken = tunnel.store().take(&address, |_| {
                    if left == 0 {
                        return false;
                    }
                    left -= 1;
                    true
                });
                let values: Vec<serde_json::Value> = taken.iter().map(stored_json).collect();
                Ok(Frozen(serde_json::Value::Array(values)))
            })();
            reply(lua, result)
        })?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "tunnel_count",
        host_fn(lua, move |lua, address: Value| {
            let result = (|| {
                let address = text_arg(&address, "h7.tunnel: the address")?;
                check_inbox(&c, &address)?;
                let (tunnel, _) = tunnel_of(&c)?;
                Ok(tunnel.store().count(&address, false))
            })();
            reply(lua, result)
        })?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "tunnel_thread",
        host_fn(lua, move |lua, correlation: Value| {
            let result = (|| {
                let correlation = text_arg(&correlation, "h7.tunnel.thread(correlation)")?;
                c.grants.sessions(SessionAccess::Read)?;
                let (tunnel, _) = tunnel_of(&c)?;
                let values: Vec<serde_json::Value> = tunnel
                    .thread(&correlation)
                    .iter()
                    .map(envelope_json)
                    .collect();
                Ok(Frozen(serde_json::Value::Array(values)))
            })();
            reply(lua, result)
        })?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "tunnel_policy",
        host_fn(lua, move |lua, (session, accept): (Value, Value)| {
            let result = (|| {
                let session = text_arg(&session, "h7.tunnel.policy(session, accept): session")?;
                let id = session.trim_start_matches("session:").to_owned();
                let (tunnel, _) = tunnel_of(&c)?;
                if matches!(accept, Value::Nil) {
                    c.grants.sessions(SessionAccess::Read)?;
                    let now = tunnel.policy(&id, None).map_err(tunnel_error)?;
                    return Ok(policy_name(now));
                }
                c.grants.sessions(SessionAccess::Drive)?;
                let wanted = text_arg(&accept, "h7.tunnel.policy(session, accept): accept")?;
                let wanted: AcceptPolicy =
                    serde_json::from_value(serde_json::Value::String(wanted.clone()))
                        .map_err(|_| {
                            HostError::invalid_argument(format!(
                                "h7.tunnel.policy: accept is open, ask or closed, not '{wanted}'"
                            ))
                        })?;
                let now = tunnel.policy(&id, None).map_err(tunnel_error)?;
                if rank(wanted) < rank(now) {
                    return Err(HostError::new(
                        ErrorCode::PermissionDenied,
                        format!(
                            "h7.tunnel.policy: a plugin may tighten a session's policy, not loosen it ({} to {})",
                            policy_name(now),
                            policy_name(wanted)
                        ),
                    ));
                }
                let set = tunnel.policy(&id, Some(wanted)).map_err(tunnel_error)?;
                Ok(policy_name(set))
            })();
            reply(lua, result)
        })?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "tunnel_recv",
        host_async_reply(lua, move |_lua, opts: Value| {
            let prepared = (|| {
                let opts = options(&opts, "h7.tunnel.recv")?;
                let address =
                    optional_text(&opts, "address", "h7.tunnel.recv")?.unwrap_or_else(|| me(&c));
                check_inbox(&c, &address)?;
                if matches!(Address::parse(&address), Ok(Address::Session(_))) {
                    return Err(HostError::invalid_argument(
                        "h7.tunnel.recv: a session's messages are its agent's to read",
                    ));
                }
                let filter = Filter {
                    from: optional_text(&opts, "from", "h7.tunnel.recv")?,
                    correlation: optional_text(&opts, "correlation", "h7.tunnel.recv")?,
                    kind: optional_text(&opts, "kind", "h7.tunnel.recv")?
                        .map(|k| kind_arg(&k))
                        .transpose()?,
                };
                let timeout = millis(&opts, "timeout", RECV_DEFAULT, RECV_MAX)?;
                Ok((address, filter, timeout, tunnel_of(&c)?))
            })();
            async move {
                let (address, filter, timeout, (tunnel, runtime)) = prepared?;
                let what = address.clone();
                let got = on_runtime(&runtime, async move {
                    Ok(tunnel.recv(&address, timeout, |e| filter.keeps(e)).await)
                })
                .await?;
                match got {
                    Some(envelope) => Ok(Frozen(envelope_json(&envelope))),
                    None => Err(HostError::new(
                        ErrorCode::Timeout,
                        format!("h7.tunnel.recv: nothing arrived for {what}"),
                    )),
                }
            }
        })?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "tunnel_on",
        host_fn(lua, move |lua, handler: Value| {
            let result = (|| {
                let Value::Function(handler) = handler else {
                    return Err(HostError::invalid_argument(
                        "h7.tunnel.on(fn): fn must be a function",
                    ));
                };
                tunnel_of(&c)?;
                let pump = tokio::task::spawn_local(on_pump(Rc::clone(&c), lua.weak(), handler))
                    .abort_handle();
                if let Some(old) = c.ext.tunnel.on.borrow_mut().replace(pump) {
                    old.abort();
                }
                Ok(())
            })();
            reply(lua, result)
        })?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "tunnel_watch",
        host_fn(lua, move |lua, handler: Value| {
            let result = (|| {
                let Value::Function(handler) = handler else {
                    return Err(HostError::invalid_argument(
                        "h7.tunnel.watch(fn): fn must be a function",
                    ));
                };
                c.grants.sessions(SessionAccess::Read)?;
                let (tunnel, _) = tunnel_of(&c)?;
                let pump = tokio::task::spawn_local(watch_pump(
                    Rc::clone(&c),
                    lua.weak(),
                    handler,
                    tunnel,
                ))
                .abort_handle();
                c.ext.tunnel.watches.borrow_mut().push(pump);
                Ok(())
            })();
            reply(lua, result)
        })?,
    )?;

    // The box of a mailbox: `box:<scope>/<name>/<to>`, after the scope's memory grant.
    let c = Rc::clone(cx);
    raw.set(
        "tunnel_box",
        host_fn(
            lua,
            move |lua, (scope, name, to, session): (Value, Value, Value, Value)| {
                let result = (|| {
                    let scope = text_arg(&scope, "h7.mailbox: the scope")?;
                    let name = text_arg(&name, "h7.mailbox: the name")?;
                    let to = text_arg(&to, "h7.mailbox: the address")?;
                    let session = match session {
                        Value::Nil => None,
                        other => Some(text_arg(&other, "h7.mailbox: opts.session")?),
                    };
                    let needs_session = || {
                        session.clone().ok_or_else(|| {
                            HostError::invalid_argument(format!(
                                "a {scope} mailbox needs a session: pass {{ session = id }}"
                            ))
                        })
                    };
                    let key = match scope.as_str() {
                        "global" => {
                            c.grants.memory(MemoryScope::Global)?;
                            "global".to_owned()
                        }
                        "project" => {
                            c.grants.memory(MemoryScope::Project)?;
                            let link = c.link.as_ref().ok_or_else(no_server)?;
                            let root = link
                                .actions
                                .project_root(&needs_session()?)
                                .map_err(super::core_host_error)?;
                            format!("project-{}", root_id(&root))
                        }
                        "session" => {
                            c.grants.memory(MemoryScope::Session)?;
                            format!("session-{}", needs_session()?)
                        }
                        other => {
                            return Err(HostError::invalid_argument(format!(
                                "h7.mailbox: scope is global, project or session, not '{other}'"
                            )));
                        }
                    };
                    Ok(format!("box:{key}/{name}/{to}"))
                })();
                reply(lua, result)
            },
        )?,
    )?;
    Ok(())
}

fn policy_name(policy: AcceptPolicy) -> &'static str {
    match policy {
        AcceptPolicy::Open => "open",
        AcceptPolicy::Ask => "ask",
        AcceptPolicy::Closed => "closed",
    }
}
