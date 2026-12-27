//! Approvals (apis/approvals, design spec 5.5 and 9.4): narrow-only policy,
//! and what is pending.
//!
//! - **narrow:** a plugin's narrower answers pass, ask or deny, and may
//!   narrow the "don't ask again" offer. It can never allow: its answers
//!   become h7-core's [`Verdicts`], and [`gate::compose`] allows only by a
//!   rule the user made. An error, an answer that is not a verdict, or an
//!   answer after the deadline counts as Ask; a narrower whose plugin was
//!   turned off for faults counts as Ask until the user fixes, disables or
//!   removes it ([`ApprovalsHost::faulted`], [`ApprovalsHost::forget`]).
//!   [`ApprovalsPolicy`] is the gate's [`Policy`] over them. The runtime
//!   loads a plugin with scope `narrow` eagerly (M3.5), so none is missed.
//! - **observe:** `Pending` (oldest first, live) and the `Requested` and
//!   `Resolved` signals. The hub reports each request that asks the user,
//!   when a window shows its card on screen (`Seen`), and how it ended.
//!   Approval cards stay core's: nothing here draws or changes one (9.5).

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use h7_core::gate::{self, GateRequest, Narrow, OfferChoice, Policy, RuleScope, Verdicts};
use h7_lua::PluginId;
use h7_lua::error::H7Error;
use serde_json::Value;
use tokio::sync::watch;

use super::{Caller, need_scope};

/// The service's key in plugin.toml.
pub const SERVICE: &str = "approvals";

/// `narrow` implies `observe` (apis/approvals/service.toml).
pub const IMPLIES: &[(&str, &str)] = &[("narrow", "observe")];

/// Signals waiting for one plugin. Past this, the oldest go.
const QUEUE_CAP: usize = 1024;

/// The longest deny reason kept, in characters.
const MAX_REASON: usize = 500;

/// A tool call as plugins see it (Sessions' `ToolCall`). `kind`, `verb`
/// and `target` come from [`ToolCall::of`], a stand-in for h7-backend's
/// `ToolView` (M0.6): use `ToolView::of` once it lands.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    /// The call's id, when the request names it.
    pub id: String,
    pub name: String,
    pub kind: &'static str,
    pub verb: String,
    pub target: String,
    /// The full input, never the copy cut for the wire.
    pub input: Value,
    pub agent_id: Option<String>,
    /// When the call was made, in Unix ms: when it asked, for a request.
    pub at_ms: u64,
}

impl ToolCall {
    pub fn of(name: &str, input: &Value, agent_id: Option<String>) -> ToolCall {
        let arg = |key: &str| {
            let s = input.get(key).and_then(Value::as_str).unwrap_or_default();
            s.lines().next().unwrap_or_default().to_string()
        };
        let (kind, verb, target) = match name {
            "Bash" | "PowerShell" => ("run", "Run", arg("command")),
            "Read" => ("look", "Read", arg("file_path")),
            "Grep" | "Glob" => ("look", "Search", arg("pattern")),
            "Edit" | "MultiEdit" => ("edit", "Edit", arg("file_path")),
            "NotebookEdit" => ("edit", "Edit", arg("notebook_path")),
            "Write" => ("create", "Write", arg("file_path")),
            "WebFetch" => ("web", "Fetch", arg("url")),
            "WebSearch" => ("web", "Search", arg("query")),
            "Task" | "Agent" => ("agent", "Task", arg("description")),
            "Skill" => ("agent", "Skill", arg("skill")),
            "TodoWrite" | "ExitPlanMode" => ("plan", "Plan", String::new()),
            _ if name.starts_with("mcp__") => ("mcp", name, String::new()),
            _ => ("other", name, String::new()),
        };
        ToolCall {
            id: String::new(),
            name: name.to_string(),
            kind,
            verb: verb.to_string(),
            target,
            input: input.clone(),
            agent_id,
            at_ms: 0,
        }
    }

    /// The same call, named by the backend's id for it (`tool_use_id`).
    pub fn with_id(mut self, id: Option<&str>) -> ToolCall {
        self.id = id.unwrap_or_default().to_string();
        self
    }
}

/// The wall clock in Unix ms.
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// What approval patterns match for tool `name` with `input`
/// (`ToolCall.Subjects`): for a command, the whole command, then each
/// part split at `;`, `&`, `|` and line breaks, trimmed; for a file tool,
/// its path with `\` read as `/` (and lowercased on Windows); for a web
/// fetch, the URL's host, lowercased. Nothing for any other tool.
pub fn subjects(name: &str, input: &Value) -> Vec<String> {
    let text = |key: &str| input.get(key).and_then(Value::as_str).map(str::to_string);
    match name {
        "Bash" | "PowerShell" => {
            let Some(command) = text("command") else {
                return Vec::new();
            };
            let mut out = vec![command.clone()];
            // A script may have thousands of lines.
            let mut seen = HashSet::from([command.as_str()]);
            for part in command.split([';', '&', '|', '\n', '\r']) {
                let part = part.trim();
                if !part.is_empty() && seen.insert(part) {
                    out.push(part.to_string());
                }
            }
            out
        }
        "Read" | "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => {
            let key = if name == "NotebookEdit" {
                "notebook_path"
            } else {
                "file_path"
            };
            let Some(path) = text(key) else {
                return Vec::new();
            };
            let path = path.replace('\\', "/");
            vec![if cfg!(windows) {
                path.to_lowercase()
            } else {
                path
            }]
        }
        "WebFetch" => {
            let Some(url) = text("url") else {
                return Vec::new();
            };
            let rest = url.split_once("://").map_or(url.as_str(), |(_, r)| r);
            let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
            let host = host.rsplit('@').next().unwrap_or_default();
            let host = host.split(':').next().unwrap_or_default();
            if host.is_empty() {
                Vec::new()
            } else {
                vec![host.to_lowercase()]
            }
        }
        _ => Vec::new(),
    }
}

/// What a narrower is given (`ApprovalRequest`).
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalRequest {
    pub id: String,
    pub session: String,
    pub tool: ToolCall,
    /// Set when a subagent asks.
    pub agent_id: Option<String>,
    /// The scopes core would offer for "don't ask again".
    pub offer: Vec<&'static str>,
}

impl ApprovalRequest {
    fn of(req: &GateRequest) -> ApprovalRequest {
        let offer = (req.offer.as_ref())
            .map(|o| {
                (RuleScope::OFFERABLE.into_iter())
                    .filter(|s| o.scopes.contains(s))
                    .map(RuleScope::name)
                    .collect()
            })
            .unwrap_or_default();
        ApprovalRequest {
            id: req.request_id.clone(),
            session: req.session_id.clone(),
            tool: ToolCall {
                id: req.tool_use_id.clone().unwrap_or_default(),
                at_ms: now_ms(),
                ..ToolCall::of(&req.tool, &req.input, req.agent_id.clone())
            },
            agent_id: req.agent_id.clone(),
            offer,
        }
    }
}

/// A narrower's answer as Luau gives it (`Verdict`); `None` from the
/// narrower is no opinion. Checked by the host: Luau's types are no
/// guarantee.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Verdict {
    /// `ask`, `deny`, or none (pass).
    pub verdict: Option<String>,
    pub reason: Option<String>,
    /// A subset of the request's offer; empty removes it.
    pub offer: Option<Vec<String>>,
}

/// A plugin's narrower: `Err` is an error it raised. The `Instant` is the
/// deadline: an answer after it counts as Ask. The VM's entry budget
/// (h7-lua's) interrupts plugin code that runs on, so it holds no thread
/// for long.
pub type Narrower =
    Arc<dyn Fn(&ApprovalRequest, Instant) -> Result<Option<Verdict>, String> + Send + Sync>;

/// `Approvals:Narrow`'s handle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NarrowHandle {
    plugin: PluginId,
    generation: u64,
}

/// One request waiting for the user (`PendingApproval`).
#[derive(Debug, Clone, PartialEq)]
pub struct PendingApproval {
    pub id: String,
    pub session: String,
    pub tool: ToolCall,
    pub agent_id: Option<String>,
    pub since_ms: u64,
    /// True once a window showed it on screen (not merely attached).
    pub seen: bool,
}

/// How a pending request ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Allowed,
    Denied,
    Cancelled,
}

impl Outcome {
    pub fn name(self) -> &'static str {
        match self {
            Outcome::Allowed => "allowed",
            Outcome::Denied => "denied",
            Outcome::Cancelled => "cancelled",
        }
    }
}

/// One signal fired.
#[derive(Debug, Clone, PartialEq)]
pub enum Fired {
    Requested(PendingApproval),
    Resolved(PendingApproval, Outcome),
}

struct Hook {
    plugin: PluginId,
    generation: u64,
    narrower: Narrower,
}

#[derive(Default)]
struct Inner {
    /// In load order: the first deny in this order names who refused.
    hooks: Vec<Hook>,
    /// Plugins whose narrower was lost to faults.
    lost: Vec<PluginId>,
    /// Plugins that set a narrower and did not release it: an unload
    /// keeps them here, so a fault reported after the unload still loses
    /// the narrower.
    armed: Vec<PluginId>,
    generation: u64,
    queues: HashMap<PluginId, VecDeque<Fired>>,
}

impl Inner {
    fn fire(&mut self, fired: Fired) {
        for queue in self.queues.values_mut() {
            if queue.len() >= QUEUE_CAP {
                queue.pop_front();
            }
            queue.push_back(fired.clone());
        }
    }
}

/// The Approvals host.
#[derive(Clone)]
pub struct ApprovalsHost {
    inner: Arc<Mutex<Inner>>,
    pending: Arc<watch::Sender<Vec<PendingApproval>>>,
}

impl Default for ApprovalsHost {
    fn default() -> ApprovalsHost {
        ApprovalsHost {
            inner: Arc::default(),
            pending: Arc::new(watch::channel(Vec::new()).0),
        }
    }
}

impl ApprovalsHost {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `Approvals:Narrow(fn)`: this plugin's narrower. A second call
    /// replaces the first, in its place in load order.
    pub fn narrow(
        &self,
        caller: &Caller,
        scopes: &[&str],
        narrower: Narrower,
    ) -> Result<NarrowHandle, H7Error> {
        need_scope(
            caller,
            SERVICE,
            scopes,
            "narrow",
            IMPLIES,
            "Approvals:Narrow",
        )?;
        let plugin = caller.id();
        let mut inner = self.lock();
        inner.generation += 1;
        let generation = inner.generation;
        let hook = Hook {
            plugin: plugin.clone(),
            generation,
            narrower,
        };
        match inner.hooks.iter_mut().find(|h| h.plugin == plugin) {
            Some(old) => *old = hook,
            None => inner.hooks.push(hook),
        }
        // A narrower set again replaces the one lost.
        inner.lost.retain(|p| *p != plugin);
        if !inner.armed.contains(&plugin) {
            inner.armed.push(plugin.clone());
        }
        Ok(NarrowHandle { plugin, generation })
    }

    /// The handle was dropped or disconnected: its narrower goes, unless a
    /// later `Narrow` replaced it. Whether it went (false for a stale
    /// handle, whose plugin keeps its current narrower).
    pub fn release(&self, handle: &NarrowHandle) -> bool {
        let mut inner = self.lock();
        let before = inner.hooks.len();
        (inner.hooks).retain(|h| !(h.plugin == handle.plugin && h.generation == handle.generation));
        let went = inner.hooks.len() < before;
        if went {
            inner.armed.retain(|p| *p != handle.plugin);
        }
        went
    }

    /// The plugin was turned off for faults. If it had a narrower, every
    /// request asks until [`ApprovalsHost::forget`] or a new `Narrow`.
    /// The same whether it is called before or after [`ApprovalsHost::unload`].
    pub fn faulted(&self, plugin: &PluginId) {
        let mut inner = self.lock();
        inner.hooks.retain(|h| h.plugin != *plugin);
        let had = inner.armed.contains(plugin);
        inner.armed.retain(|p| p != plugin);
        if had && !inner.lost.contains(plugin) {
            inner.lost.push(plugin.clone());
        }
    }

    /// Plugin `plugin`, which may narrow, did not load: requests ask
    /// until it sets a narrower, as for one lost to faults (a narrower
    /// must never be missed, spec 9.4).
    pub fn lose(&self, plugin: &PluginId) {
        let mut inner = self.lock();
        inner.hooks.retain(|h| h.plugin != *plugin);
        inner.armed.retain(|p| p != plugin);
        if !inner.lost.contains(plugin) {
            inner.lost.push(plugin.clone());
        }
    }

    /// The plugin's VM was made again and did not set a narrower as it
    /// loaded: the one lost with the old VM no longer holds requests to
    /// Ask. A new `Narrow` clears it the same way.
    pub fn reloaded(&self, plugin: &PluginId) {
        self.lock().lost.retain(|p| p != plugin);
    }

    /// The user fixed, disabled or removed the plugin: its lost narrower
    /// no longer holds requests to Ask.
    pub fn forget(&self, plugin: &PluginId) {
        let mut inner = self.lock();
        inner.lost.retain(|p| p != plugin);
        inner.armed.retain(|p| p != plugin);
    }

    /// The plugin unloaded: its narrower and its signals go.
    pub fn unload(&self, caller: &Caller) {
        let plugin = caller.id();
        let mut inner = self.lock();
        inner.hooks.retain(|h| h.plugin != plugin);
        inner.queues.remove(&plugin);
    }

    /// Whether a request must go through the narrowers: one is set, or
    /// one was lost.
    pub fn active(&self) -> bool {
        let inner = self.lock();
        !inner.hooks.is_empty() || !inner.lost.is_empty()
    }

    /// Every narrower's answer to `req`, run in load order until
    /// `deadline` passes. One that raises, answers something that is not a
    /// verdict, or returns after the deadline is missing (Ask).
    pub fn verdicts(&self, req: &GateRequest, deadline: Duration) -> Verdicts {
        let until = Instant::now() + deadline;
        let (hooks, lost): (Vec<(PluginId, Narrower)>, Vec<PluginId>) = {
            let inner = self.lock();
            let hooks = (inner.hooks.iter())
                .map(|h| (h.plugin.clone(), Arc::clone(&h.narrower)))
                .collect();
            (hooks, inner.lost.clone())
        };
        let request = ApprovalRequest::of(req);
        let mut verdicts = Verdicts {
            lost: lost.into_iter().map(|p| p.name).collect(),
            ..Verdicts::default()
        };
        for (plugin, narrower) in hooks {
            if Instant::now() >= until {
                verdicts.missing.push(plugin.name);
                continue;
            }
            let answer = narrower(&request, until);
            if Instant::now() > until {
                crate::log::write(format!(
                    "approvals: {} answered after the deadline: counted as ask",
                    plugin.label()
                ));
                verdicts.missing.push(plugin.name);
                continue;
            }
            match answer.and_then(|v| checked(v, &request.offer)) {
                Ok((narrow, offer)) => verdicts.answers.push((plugin.name, narrow, offer)),
                Err(why) => {
                    crate::log::write(format!(
                        "approvals: {}'s narrower failed, counted as ask: {why}",
                        plugin.label()
                    ));
                    verdicts.missing.push(plugin.name);
                }
            }
        }
        verdicts
    }

    /// The gate's [`Policy`] over this host's narrowers.
    pub fn policy(&self) -> ApprovalsPolicy {
        ApprovalsPolicy { host: self.clone() }
    }

    /// `Approvals.Pending`: every request waiting for the user, oldest
    /// first, live.
    pub fn pending(
        &self,
        caller: &Caller,
        scopes: &[&str],
    ) -> Result<watch::Receiver<Vec<PendingApproval>>, H7Error> {
        need_scope(
            caller,
            SERVICE,
            scopes,
            "observe",
            IMPLIES,
            "Approvals.Pending",
        )?;
        Ok(self.pending.subscribe())
    }

    /// The plugin connected `Requested` or `Resolved`: from now on its
    /// signals queue.
    pub fn listen(&self, caller: &Caller, scopes: &[&str]) -> Result<(), H7Error> {
        need_scope(
            caller,
            SERVICE,
            scopes,
            "observe",
            IMPLIES,
            "Approvals signals",
        )?;
        self.lock().queues.entry(caller.id()).or_default();
        Ok(())
    }

    /// The plugin's signals since it last took them, oldest first.
    pub fn take(&self, caller: &Caller) -> Vec<Fired> {
        let mut inner = self.lock();
        (inner.queues.get_mut(&caller.id()))
            .map(|q| q.drain(..).collect())
            .unwrap_or_default()
    }

    /// A request now asks the user (the hub's seam). One already pending
    /// is not added twice. Its call was made when it asked, unless it
    /// says otherwise.
    pub fn requested(&self, mut approval: PendingApproval) {
        approval.seen = false;
        if approval.tool.at_ms == 0 {
            approval.tool.at_ms = approval.since_ms;
        }
        // Held across the update and the signal, so listeners get
        // Requested and Resolved in the order the list changed.
        let mut inner = self.lock();
        let mut added = false;
        self.pending.send_if_modified(|list| {
            if list.iter().any(|p| p.id == approval.id) {
                return false;
            }
            let at = list.partition_point(|p| p.since_ms <= approval.since_ms);
            list.insert(at, approval.clone());
            added = true;
            true
        });
        if added {
            inner.fire(Fired::Requested(approval));
        }
    }

    /// A window showed the request's card on screen.
    pub fn shown(&self, id: &str) {
        self.pending.send_if_modified(|list| {
            match list.iter_mut().find(|p| p.id == id && !p.seen) {
                Some(p) => {
                    p.seen = true;
                    true
                }
                None => false,
            }
        });
    }

    /// A window showed request `id` of thread `session` on screen
    /// (`session.seen`).
    pub fn shown_in(&self, session: &str, id: &str) {
        self.pending.send_if_modified(|list| {
            let found = list.iter_mut().find(|p| p.id == id && p.session == session);
            match found {
                Some(p) if !p.seen => {
                    p.seen = true;
                    true
                }
                _ => false,
            }
        });
    }

    /// The request was answered or withdrawn.
    pub fn resolved(&self, id: &str, outcome: Outcome) {
        let mut inner = self.lock();
        let mut ended = None;
        self.pending.send_if_modified(|list| {
            let at = list.iter().position(|p| p.id == id);
            ended = at.map(|at| list.remove(at));
            ended.is_some()
        });
        if let Some(approval) = ended {
            inner.fire(Fired::Resolved(approval, outcome));
        }
    }
}

impl ApprovalsHost {
    /// Thread `session`'s requests ended with it, unanswered: each that
    /// `ends` picks leaves `Pending` and `Resolved` fires "cancelled".
    fn cancel_where(&self, ends: impl Fn(&PendingApproval) -> bool) {
        let mut inner = self.lock();
        let mut gone = Vec::new();
        self.pending.send_if_modified(|list| {
            let (out, kept): (Vec<_>, Vec<_>) = std::mem::take(list).into_iter().partition(&ends);
            *list = kept;
            gone = out;
            !gone.is_empty()
        });
        for approval in gone {
            inner.fire(Fired::Resolved(approval, Outcome::Cancelled));
        }
    }

    /// Thread `session`'s turn ended (`TurnEnded`): the main agent's
    /// requests end with it, as h7-core drops them without a cancel. A
    /// subagent's may still be answered.
    pub fn turn_ended(&self, session: &str) {
        self.cancel_where(|p| p.session == session && p.agent_id.is_none());
    }

    /// Thread `session`'s agent process ended (`Ended`): all its
    /// requests end.
    pub fn thread_ended(&self, session: &str) {
        self.cancel_where(|p| p.session == session);
    }

    /// The open threads are `open`: the requests of any other (closed
    /// or removed) end.
    pub fn threads(&self, open: &[String]) {
        self.cancel_where(|p| !open.contains(&p.session));
    }
}

/// A narrower's answer as the gate takes it, or why it is no verdict.
fn checked(answer: Option<Verdict>, offered: &[&str]) -> Result<(Narrow, OfferChoice), String> {
    let Some(v) = answer else {
        return Ok((Narrow::Pass, OfferChoice::default()));
    };
    let narrow = match v.verdict.as_deref() {
        None => Narrow::Pass,
        Some("ask") => Narrow::Ask,
        Some("deny") => Narrow::Deny {
            reason: match v.reason.as_deref().map(str::trim) {
                Some(r) if !r.is_empty() => r.chars().take(MAX_REASON).collect(),
                _ => "no reason given".into(),
            },
        },
        Some(other) => return Err(format!("Verdict is \"ask\" or \"deny\", not {other:?}")),
    };
    let offer = match v.offer {
        None => OfferChoice::default(),
        Some(list) if list.is_empty() => OfferChoice {
            suppress: true,
            scopes: None,
        },
        Some(list) => {
            let mut kept = Vec::new();
            for name in &list {
                match RuleScope::parse(name) {
                    Some(s) if RuleScope::OFFERABLE.contains(&s) => kept.push(s),
                    _ => {
                        return Err(format!(
                            "Offer holds \"session\", \"folder\" or \"global\", not {name:?}"
                        ));
                    }
                }
            }
            // Only of what core offered: a scope it did not offer is
            // dropped here and again by the gate.
            kept.retain(|s| offered.contains(&s.name()));
            OfferChoice {
                suppress: false,
                scopes: Some(kept),
            }
        }
    };
    Ok((narrow, offer))
}

/// The gate's [`Policy`]: every narrower, on a thread of its own, so the
/// session's event pump never waits for plugin code. Core arms its own
/// deadline too, so a narrower that never returns makes the request ask.
/// The thread ends once the last narrower stops, which the deadline
/// passed to each one bounds.
#[derive(Clone)]
pub struct ApprovalsPolicy {
    host: ApprovalsHost,
}

impl Policy for ApprovalsPolicy {
    fn active(&self, _cwd: &Path) -> bool {
        self.host.active()
    }

    fn decide(&self, req: GateRequest, deadline: Duration, done: Box<dyn FnOnce(Verdicts) + Send>) {
        let host = self.host.clone();
        // A narrower stuck in a loop frees this thread at the deadline
        // (it counts as Ask); the VM's own entry budget interrupts the
        // plugin code, and the runtime records that fault in its book.
        std::thread::spawn(move || done(host.verdicts(&req, deadline)));
    }
}

/// What the gate does with `req` given this host's narrowers: core's
/// [`gate::compose`] over [`ApprovalsHost::verdicts`]. For tests and the
/// plugin test harness.
pub fn decide(host: &ApprovalsHost, req: &GateRequest, deadline: Duration) -> gate::Final {
    let verdicts = host.verdicts(req, deadline);
    gate::compose(&req.eligible, req.offer.clone(), Some(&verdicts))
}

#[cfg(test)]
mod tests;
