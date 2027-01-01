//! Coded notices (spec 10.2). A notice is a `tree.notice` entry in the log
//! at the notices service's address, cleared by `tree.notice_cleared`;
//! Plan 8's deriver turns the same entries into Notice nodes for clients,
//! so the service and the tree agree by construction. The open set is a
//! fold of that log ([`apply`]), cached in redb by `own_log::folded`: the
//! service keeps no state in memory.
//!
//! A notice whose id is a once key's (error codes spec 11.2) is one
//! problem: raised again while it is open, it updates the open notice
//! instead of adding one ([`apply`]).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use h7_identity::Level;
use h7_kernel::notice::{Notice, NoticeSink};
use h7_kernel::{Address, MsgId};
use h7_services_api::errors::NoticesError;
use h7_services_api::notices::{self, NoticesService};
use h7_services_api::pb::{notices as n, problems as pp, tree};
use h7_services_api::problem;
use h7_services_api::rt;
use h7_services_host::own_log::{append_event, folded};
use h7_services_host::{CallCtx, Hosted};
use h7_store::frame::StoredEntry;
use h7_store::store::Store;
use prost::Message;
use tokio::sync::Semaphore;

/// The schema key.
pub const KEY: &str = "notices";
/// A notice's message and next step are one line each, cut to this many
/// characters (as 0.5's `services/log.rs`).
pub const TEXT_CHARS: usize = 300;
/// `list` with no limit (or 0) returns this many.
pub const DEFAULT_LIMIT: usize = 100;
/// `list` never returns more than this many.
pub const MAX_LIMIT: usize = 1000;
/// Kernel notices being stored at once; past it the sink drops them.
pub const SINK_IN_FLIGHT: usize = 64;

/// Called with the notices log after each entry in it, so the replicator
/// catches up and clients see the notice (`Replicator::appended`).
pub type AppendHook = Arc<dyn Fn(&Address) + Send + Sync>;

const RAISED: &str = "tree.notice";
const CLEARED: &str = "tree.notice_cleared";
/// Only core callers raise codes in this area.
const CORE_AREA: &str = "h7";

/// `<owner>/<name>`: the owner is `h7` or a plugin's name, as written
/// (lowercase letters, digits and dashes); the name is lowercase letters,
/// digits and `_` (error codes spec 5.1). Through 0.6.x the owner may also
/// hold `_`, the old form of a dashed name (spec 18.2).
pub fn valid_code(code: &str) -> bool {
    let part = |s: &str, dash: bool| {
        !s.is_empty()
            && s.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || (dash && b == b'-')
            })
    };
    matches!(code.split_once('/'), Some((owner, name)) if part(owner, true) && part(name, false))
}

/// One line, as 0.5's `one_line`: every run of whitespace (line breaks,
/// tabs, U+2028 and the like) becomes one space, the ends are trimmed, and
/// other control characters (terminal escapes) are dropped. At most
/// [`TEXT_CHARS`] characters.
fn one_line(text: &str) -> String {
    let visible: String = text
        .chars()
        .filter(|c| !c.is_control() || c.is_whitespace())
        .collect();
    visible
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(TEXT_CHARS)
        .collect()
}

/// The open notices of a notices log, newest first.
pub fn open_notices(entries: &[StoredEntry]) -> Vec<n::Notice> {
    let mut state = n::ListReply::default();
    for e in entries {
        apply(&mut state, e);
    }
    state.notices.reverse();
    state.notices
}

/// Folds one entry into the open notices (oldest first). A raise with
/// the id of an open notice updates its words and keeps its place and
/// first time. Entries of other kinds, payloads that do not decode and a
/// second clear are ignored.
pub fn apply(state: &mut n::ListReply, e: &StoredEntry) {
    let open = &mut state.notices;
    match e.entry.kind.as_str() {
        RAISED => {
            let Ok(ev) = tree::NoticeEvent::decode(e.entry.payload.as_ref()) else {
                return;
            };
            if let Some(x) = open.iter_mut().find(|x| x.id == ev.id) {
                x.level = ev.level;
                x.code = ev.code;
                x.message = ev.message;
                x.next = ev.next;
                x.problem = ev.problem;
                return;
            }
            open.push(n::Notice {
                id: ev.id,
                level: ev.level,
                code: ev.code,
                message: ev.message,
                next: ev.next,
                at_ms: e.entry.time_ms,
                source: e.entry.actor.to_string(),
                problem: ev.problem,
            });
        }
        CLEARED => {
            if let Ok(ev) = tree::NoticeClearedEvent::decode(e.entry.payload.as_ref()) {
                open.retain(|x| x.id != ev.id);
            }
        }
        _ => {}
    }
}

fn bad(why: &str) -> NoticesError {
    NoticesError::NoticesBadNotice {
        why: why.to_owned(),
    }
}

fn code_area(code: &str) -> &str {
    code.split_once('/').map_or(code, |(area, _)| area)
}

/// Whether `owner` is plugin `plugin`'s owner: its name as written, or,
/// through 0.6.x, the old form with `-` as `_` (`git_sync` for
/// `git-sync`, error codes spec 18.2).
fn owns(plugin: &str, owner: &str) -> bool {
    owner == plugin || (plugin.contains('-') && owner == plugin.replace('-', "_"))
}

/// The schema's owner rule, and the code to keep: a plugin raises codes
/// it owns, under its own name as written (error codes spec 5.1); an old
/// underscore owner from a dashed plugin is rewritten to the dash form.
/// Only core callers (I0, not a plugin) raise `h7/...` codes. Other
/// callers (agent threads, clients) may raise any other owner, a
/// plugin's included: the schema forbids them only `h7/`, and the
/// notice's `source` names who raised it.
fn check_owner(ctx: &CallCtx, code: String) -> Result<String, NoticesError> {
    let area = code_area(&code);
    match ctx.plugin_name() {
        Some(plugin) if !owns(plugin, area) => {
            Err(bad(&format!("a plugin raises codes it owns: {plugin}/...")))
        }
        Some(plugin) if area != plugin => {
            let name = code.split_once('/').map_or("", |(_, name)| name);
            Ok(format!("{plugin}/{name}"))
        }
        Some(_) => Ok(code),
        None if area == CORE_AREA && ctx.runs_as() != Level::I0 => {
            Err(bad("only core raises h7/ codes"))
        }
        None => Ok(code),
    }
}

/// Whether `ctx` may clear `notice`: a plugin clears only notices it owns
/// raised at or below its own address, so it cannot hide the kernel's
/// `h7/...` notices about itself; any other caller holding
/// `notices:clear` clears any.
fn may_clear(ctx: &CallCtx, notice: &n::Notice) -> bool {
    let Some(plugin) = ctx.plugin_name() else {
        return true;
    };
    if !owns(plugin, code_area(&notice.code)) {
        return false;
    }
    let own = ctx.caller().to_string();
    let source = notice.source.as_str();
    source == own
        || source
            .strip_prefix(own.as_str())
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Who raised a notice, as `Problem.from` names it.
fn from_of(ctx: &CallCtx) -> String {
    match ctx.plugin_name() {
        Some(plugin) => format!("plugin:{plugin}"),
        None => problem::FROM_SERVER.to_string(),
    }
}

/// `req` with its envelope and old fields agreeing (error codes spec
/// 9.3). With `problem` set, level, code, message and next come from it;
/// the old code field keeps a renamed code's old name. Without it, a code
/// H7's registry knows gets an envelope; another (a plugin's own) goes
/// without one until plugin codes are read here. Either way `show` is
/// applied first (spec 6.6), so the old fields never carry text it keeps
/// back.
fn with_problem(ctx: &CallCtx, mut req: n::RaiseRequest) -> n::RaiseRequest {
    if let Some(p) = req.problem.take() {
        req.problem = Some(problem::shown(p));
    }
    match req.problem.as_mut() {
        Some(p) => {
            p.from = from_of(ctx);
            p.code = problem::current_code(&p.code).to_string();
            p.message = one_line(&p.message);
            p.next = one_line(&p.next);
            req.level = problem::level_of(p.severity).to_string();
            req.code = problem::legacy_code(&p.code).to_string();
            req.message = p.message.clone();
            req.next = p.next.clone();
        }
        None if problem::known(&req.code) => {
            let p = problem::notice_problem(
                &req.code,
                &one_line(&req.message),
                &one_line(&req.next),
                None,
                &from_of(ctx),
            );
            req.code = problem::legacy_code(&p.code).to_string();
            req.message = p.message.clone();
            req.problem = Some(p);
        }
        None => {}
    }
    req
}

/// Whether `req` goes to server.log instead of becoming a notice: its
/// code is `show = "log"` (error codes spec 6.6). It is logged here.
fn kept_in_log(req: &n::RaiseRequest, raised: &str) -> bool {
    let Some(p) = req.problem.as_ref().filter(|p| problem::log_only(p)) else {
        return false;
    };
    log_only_notice(p, raised);
    true
}

/// Writes a notice kept from windows to server.log at its severity's
/// level (error codes spec 6.3).
fn log_only_notice(p: &pp::Problem, text: &str) {
    let code = p.code.as_str();
    match problem::level_of(p.severity) {
        "info" => tracing::info!(code, "a notice for the log only: {text}"),
        "warn" => tracing::warn!(code, "a notice for the log only: {text}"),
        _ => tracing::error!(code, "a notice for the log only: {text}"),
    }
}

/// The open notices of `log`, oldest first.
async fn open_in(store: &Store, log: &Address) -> Result<Vec<n::Notice>, rt::ServiceError> {
    let key = format!("notices/open/{log}");
    let state: n::ListReply = folded(store, log, &key, apply).await?;
    Ok(state.notices)
}

/// The `notices` service: raise, clear and list coded notices.
pub struct Notices {
    store: Arc<Store>,
    hook: Option<AppendHook>,
}

impl Notices {
    pub fn new(store: Arc<Store>) -> Notices {
        Notices { store, hook: None }
    }

    /// `hook` hears of each entry this service writes.
    #[must_use]
    pub fn with_hook(mut self, hook: AppendHook) -> Notices {
        self.hook = Some(hook);
        self
    }

    fn appended(&self, log: &Address) {
        if let Some(hook) = &self.hook {
            hook(log);
        }
    }

    /// The open notices of the log at `ctx.service()`, oldest first.
    async fn open(&self, ctx: &CallCtx) -> Result<Vec<n::Notice>, NoticesError> {
        open_in(&self.store, ctx.service())
            .await
            .map_err(NoticesError::Other)
    }
}

impl NoticesService<CallCtx> for Notices {
    fn raise<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: n::RaiseRequest,
    ) -> rt::BoxFuture<'a, Result<n::RaiseReply, NoticesError>> {
        Box::pin(async move {
            // The text as raised, for server.log when `show` keeps it back.
            let raised = match &req.problem {
                Some(p) => one_line(&p.message),
                None => one_line(&req.message),
            };
            let req = with_problem(ctx, req);
            if !matches!(req.level.as_str(), "info" | "warn" | "error") {
                return Err(bad("level is info, warn or error"));
            }
            // The envelope's code is the current name; the old field may
            // keep a renamed code's old name.
            let current = (req.problem.as_ref()).map_or(req.code.as_str(), |p| p.code.as_str());
            if !valid_code(current) {
                return Err(bad("code is owner/snake_case"));
            }
            check_owner(ctx, current.to_string())?;
            if kept_in_log(&req, &raised) {
                return Ok(n::RaiseReply { id: String::new() });
            }
            let code = check_owner(ctx, req.code)?;
            let message = one_line(&req.message);
            if message.is_empty() {
                return Err(bad("message is not empty"));
            }
            let id = MsgId::generate().to_string();
            let ev = tree::NoticeEvent {
                id: id.clone(),
                level: req.level,
                code,
                message,
                next: one_line(&req.next),
                problem: req.problem,
            };
            append_event(
                &self.store,
                ctx.service(),
                ctx.caller(),
                RAISED,
                &ev,
                Some(ctx.trace()),
                ctx.taint().bits(),
            )
            .await
            .map_err(NoticesError::Other)?;
            self.appended(ctx.service());
            Ok(n::RaiseReply { id })
        })
    }

    fn clear<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: n::ClearRequest,
    ) -> rt::BoxFuture<'a, Result<n::ClearReply, NoticesError>> {
        Box::pin(async move {
            let open = self.open(ctx).await?;
            if !open.iter().any(|x| x.id == req.id && may_clear(ctx, x)) {
                return Ok(n::ClearReply { cleared: false });
            }
            let ev = tree::NoticeClearedEvent { id: req.id };
            append_event(
                &self.store,
                ctx.service(),
                ctx.caller(),
                CLEARED,
                &ev,
                Some(ctx.trace()),
                ctx.taint().bits(),
            )
            .await
            .map_err(NoticesError::Other)?;
            self.appended(ctx.service());
            Ok(n::ClearReply { cleared: true })
        })
    }

    fn list<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: n::ListRequest,
    ) -> rt::BoxFuture<'a, Result<n::ListReply, NoticesError>> {
        Box::pin(async move {
            let mut notices = self.open(ctx).await?;
            notices.reverse();
            let limit = req
                .limit
                .filter(|l| *l > 0)
                .map_or(DEFAULT_LIMIT, |l| usize::try_from(l).unwrap_or(MAX_LIMIT));
            notices.truncate(limit.min(MAX_LIMIT));
            Ok(n::ListReply { notices })
        })
    }
}

impl Hosted for Notices {
    fn key(&self) -> &'static str {
        KEY
    }

    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        method: &str,
        args: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        notices::dispatch(self, ctx, method, args)
    }
}

/// The kernel's notices (supervisor faults, dropped letters) as `tree.notice`
/// entries (level `warn`) in `log`, written by the actor the notice is about
/// so the notice's source names it. `notice` never blocks the kernel: it
/// spawns the append on `handle`, at most [`SINK_IN_FLIGHT`] at once, and
/// drops a notice past that, counting the drops and logging them once per
/// run of drops (a flood must not become a log flood). A notice raised after
/// the runtime shut down is lost.
pub struct NoticesSink {
    store: Arc<Store>,
    log: Address,
    handle: tokio::runtime::Handle,
    in_flight: Arc<Semaphore>,
    dropped: AtomicU64,
    hook: Option<AppendHook>,
}

impl NoticesSink {
    pub fn new(store: Arc<Store>, log: Address, handle: tokio::runtime::Handle) -> NoticesSink {
        NoticesSink::with_in_flight(store, log, handle, SINK_IN_FLIGHT)
    }

    fn with_in_flight(
        store: Arc<Store>,
        log: Address,
        handle: tokio::runtime::Handle,
        permits: usize,
    ) -> NoticesSink {
        NoticesSink {
            store,
            log,
            handle,
            in_flight: Arc::new(Semaphore::new(permits)),
            dropped: AtomicU64::new(0),
            hook: None,
        }
    }

    /// `hook` hears of each entry this sink writes.
    #[must_use]
    pub fn with_hook(mut self, hook: AppendHook) -> NoticesSink {
        self.hook = Some(hook);
        self
    }
}

/// Who a kernel notice is from: the plugin when it is about a plugin (a
/// plugin stop, say), so it agrees with the plugin's other carriers; else
/// the server.
fn notice_from(addr: &Address) -> String {
    match (addr.kind(), addr.id()) {
        (Some("plugin"), Some(name)) => format!("plugin:{name}"),
        _ => problem::FROM_SERVER.to_owned(),
    }
}

impl NoticeSink for NoticesSink {
    fn notice(&self, notice: Notice) {
        let Ok(permit) = Arc::clone(&self.in_flight).try_acquire_owned() else {
            if self.dropped.fetch_add(1, Ordering::Relaxed) == 0 {
                tracing::warn!(code = notice.code, addr = %notice.addr, "kernel notices are being dropped: too many are being stored");
            }
            return;
        };
        let dropped = self.dropped.swap(0, Ordering::Relaxed);
        if dropped > 0 {
            tracing::warn!(
                dropped,
                "kernel notices were dropped while too many were being stored"
            );
        }
        let (store, log) = (Arc::clone(&self.store), self.log.clone());
        let hook = self.hook.clone();
        let message = match one_line(&notice.detail) {
            m if m.is_empty() => notice.code.to_owned(),
            m => m,
        };
        let next = one_line(notice.next);
        let from = notice_from(&notice.addr);
        let envelope = problem::notice_problem(notice.code, &message, &next, None, &from);
        // A `log` code never becomes a notice (error codes spec 6.6).
        if problem::log_only(&envelope) {
            log_only_notice(&envelope, &format!("{}: {message}", notice.addr));
            drop(permit);
            return;
        }
        let id = (notice.id.clone()).unwrap_or_else(|| MsgId::generate().to_string());
        let ev = tree::NoticeEvent {
            id,
            level: problem::level_of(envelope.severity).into(),
            code: problem::legacy_code(&envelope.code).to_string(),
            message: envelope.message.clone(),
            next,
            problem: Some(envelope),
        };
        self.handle.spawn(async move {
            match append_event(&store, &log, &notice.addr, RAISED, &ev, None, 0).await {
                Ok(_) => {
                    if let Some(hook) = hook {
                        hook(&log);
                    }
                }
                Err(e) => {
                    tracing::warn!(code = %e.code, "a kernel notice could not be stored: {}", e.message);
                }
            }
            drop(permit);
        });
    }

    /// Clears the core's (`h7/...`) notices `addr` is the source of, those
    /// of earlier runs too. What a plugin raised itself is its own to clear.
    fn recovered(&self, addr: &Address) {
        let (store, log) = (Arc::clone(&self.store), self.log.clone());
        let (hook, addr) = (self.hook.clone(), addr.clone());
        self.handle.spawn(async move {
            let done = async {
                let source = addr.to_string();
                for x in open_in(&store, &log).await? {
                    if x.source != source || code_area(&x.code) != CORE_AREA {
                        continue;
                    }
                    let ev = tree::NoticeClearedEvent { id: x.id };
                    append_event(&store, &log, &addr, CLEARED, &ev, None, 0).await?;
                    if let Some(hook) = &hook {
                        hook(&log);
                    }
                }
                Ok::<(), rt::ServiceError>(())
            };
            if let Err(e) = done.await {
                tracing::warn!(addr = %addr, code = %e.code, "its notices could not be cleared: {}", e.message);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn one_line_joins_trims_and_cuts() {
        assert_eq!(one_line(" a\r\n\nb "), "a b");
        assert_eq!(
            one_line("x".repeat(TEXT_CHARS + 5).as_str()).len(),
            TEXT_CHARS
        );
        assert_eq!(
            one_line("\u{e9}".repeat(TEXT_CHARS + 5).as_str())
                .chars()
                .count(),
            TEXT_CHARS
        );
        assert!(one_line(" \n ").is_empty());
        assert_eq!(one_line("a \n b\tc"), "a b c");
        assert_eq!(
            one_line("a\u{2028}b\u{2029}c\u{85}d\u{b}e\u{c}f"),
            "a b c d e f"
        );
        assert_eq!(one_line("red \u{1b}[31mtext\u{7}"), "red [31mtext");
    }

    #[test]
    fn a_plugin_owns_its_name_and_the_old_underscore_form() {
        assert!(owns("git-sync", "git-sync") && owns("git-sync", "git_sync"));
        assert!(owns("notes", "notes") && !owns("notes", "other"));
        // Only a dashed name has an old form.
        assert!(!owns("git_sync", "git-sync"));
        assert_eq!(code_area("git-sync/x"), "git-sync");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_full_sink_drops_at_once_and_counts() {
        let env = h7_services_host::testing::TestEnv::new();
        let store = env.store();
        let log = env.addr("svc/notices");
        let sink = NoticesSink::with_in_flight(
            Arc::clone(&store),
            log.clone(),
            tokio::runtime::Handle::current(),
            0,
        );
        let start = std::time::Instant::now();
        for _ in 0..3 {
            sink.notice(Notice::new(
                "h7/actor_failed",
                env.addr("thread/1"),
                "x",
                "y",
            ));
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
        assert_eq!(sink.dropped.load(Ordering::Relaxed), 3);
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(
            h7_services_host::own_log::read_all(&store, &log, 10)
                .await
                .unwrap()
                .is_empty()
        );
    }
}
