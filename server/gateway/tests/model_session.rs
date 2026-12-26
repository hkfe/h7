//! Shuttle models of the gateway session (Plan 8 Task 17, decisions 10 and 12).
//!
//! Run on the devbox only:
//! `RUSTFLAGS="--cfg shuttle" cargo test -p h7-gateway --test model_session --release -- --include-ignored`
//! (`SHUTTLE_ITERS` sets the iterations per scheduler, default 10 000).
//!
//! The tests are `#[ignore]` until Task 17 lands: the session, its
//! supervisor and the gateway are not on `core-0.6` yet, so the system under
//! test below is a line-for-line port of the plan's `Gateway::start` /
//! `send_to` / `client_gone` supervisor and of `Session::run` / `chunk` /
//! `over_rate` / `retry_held`, written against shuttle's primitives (only
//! std and shuttle, no gateway types). `PLAN` is the plan as written; the
//! fixed variant adds the fixes this model proposes. Once Task 17 lands,
//! swap the port for the real types.
//!
//! Model (a), supervision (review I7, I10): a client's session ends (the
//! link went away) or panics while the client reconnects. Invariants: the
//! presence and grant of the newest session survive the old session's
//! cleanup; with no newer session the cleanup removes them; a panic ends
//! only that session and raises exactly one `h7/gateway_session_failed`.
//!
//! Model (c), the reliable-event hold (decision 10, review I11): a client
//! sends reliable remote events faster than the remote's rate. Invariants:
//! at most `held_cap` events are held; the session does not read its
//! mailbox while `held_cap` wait; every accepted event is dispatched exactly
//! once, in the order the session accepted them (nothing is dropped).

#![cfg(shuttle)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use shuttle::sync::{Condvar, Mutex};
use shuttle::thread::{self, JoinHandle};

// ---------------------------------------------------------------- harness

fn iters() -> usize {
    std::env::var("SHUTTLE_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(10_000)
}

fn explore<F>(f: F)
where
    F: Fn() + Send + Sync + 'static,
{
    let f = Arc::new(f);
    let g = f.clone();
    shuttle::check_random(move || g(), iters());
    shuttle::check_pct(move || f(), iters(), 3);
}

fn violation<F>(f: F, n: usize) -> Option<String>
where
    F: Fn() + Send + Sync + 'static,
{
    let r = catch_unwind(AssertUnwindSafe(|| shuttle::check_random(f, n)));
    r.err().map(|e| {
        e.downcast_ref::<String>()
            .cloned()
            .or_else(|| e.downcast_ref::<&str>().map(|s| (*s).to_owned()))
            .unwrap_or_default()
    })
}

fn expect_violation<F>(f: F, needle: &str)
where
    F: Fn() + Send + Sync + 'static,
{
    match violation(f, 200_000) {
        Some(msg) => assert!(msg.contains(needle), "found a different violation: {msg}"),
        None => panic!("the plan as written should violate: {needle}"),
    }
}

const SESSION_FAILED: &str = "h7/gateway_session_failed";

// ===================================================== model (a): supervision

/// What a session's mailbox carries in this model.
enum Msg {
    Attach,
    Crash,
}

/// A bounded tokio mpsc channel: `try_send` is `Closed` once the receiver
/// is gone; `recv` is `None` once every sender is gone and it is empty.
#[derive(Default)]
struct MailboxState {
    queue: VecDeque<Msg>,
    senders: usize,
    receiver: bool,
}

struct Mailbox {
    st: Mutex<MailboxState>,
    cv: Condvar,
}

enum SendErr {
    Full,
    Closed,
}

impl Mailbox {
    fn new() -> Arc<Mailbox> {
        Arc::new(Mailbox {
            st: Mutex::new(MailboxState {
                senders: 1,
                receiver: true,
                ..Default::default()
            }),
            cv: Condvar::new(),
        })
    }

    fn try_send(&self, m: Msg, cap: usize) -> Result<(), SendErr> {
        let mut st = self.st.lock().unwrap();
        if !st.receiver {
            return Err(SendErr::Closed);
        }
        if st.queue.len() >= cap {
            return Err(SendErr::Full);
        }
        st.queue.push_back(m);
        self.cv.notify_all();
        Ok(())
    }

    fn drop_sender(&self) {
        let mut st = self.st.lock().unwrap();
        st.senders -= 1;
        self.cv.notify_all();
    }

    fn recv(&self) -> Option<Msg> {
        let mut st = self.st.lock().unwrap();
        loop {
            if let Some(m) = st.queue.pop_front() {
                return Some(m);
            }
            if st.senders == 0 {
                return None;
            }
            st = self.cv.wait(st).unwrap();
        }
    }

    fn drop_receiver(&self) {
        let mut st = self.st.lock().unwrap();
        st.receiver = false;
        st.queue.clear();
        self.cv.notify_all();
    }
}

struct Handle {
    id: u64,
    tx: Arc<Mailbox>,
}

#[derive(Default)]
struct Stats {
    started: u64,
    ended: u64,
    failed: u64,
    last_failure: Option<String>,
    /// Harness only: supervisors that finished their whole cleanup.
    supervised: u64,
}

/// The replicator's Presence node and the client grant for one client,
/// tagged with the session that wrote them so the checks can tell whose
/// they are (the real node is keyed only by the client address).
#[derive(Default)]
struct ClientState {
    presence: Option<u64>,
    grant: Option<u64>,
}

/// Which of this model's fixes are on (`PLAN`: none, the plan as written).
#[derive(Clone, Copy)]
struct GwFixes {
    /// G1: the supervisor's cleanup runs under the sessions lock.
    cleanup_under_lock: bool,
    /// G3: `client_gone` names the session its link was bound to.
    gone_by_session: bool,
}

impl GwFixes {
    const PLAN: GwFixes = GwFixes {
        cleanup_under_lock: false,
        gone_by_session: false,
    };
    const ALL: GwFixes = GwFixes {
        cleanup_under_lock: true,
        gone_by_session: true,
    };
}

struct Gateway {
    fix: GwFixes,
    sessions: Mutex<HashMap<u32, Handle>>,
    state: Mutex<ClientState>,
    notices: Mutex<Vec<String>>,
    stats: Mutex<Stats>,
    next_id: Mutex<u64>,
    supervisors: Mutex<Vec<JoinHandle<()>>>,
    /// Session ids in attach order, plus a counter every state change
    /// bumps, so the harness threads block instead of spinning.
    attached: Mutex<(Vec<u64>, u64)>,
    attached_cv: Condvar,
}

const MAILBOX: usize = 4;

enum Ended {
    Clean,
    Panicked(&'static str),
}

impl Gateway {
    fn new(fix: GwFixes) -> Arc<Gateway> {
        Arc::new(Gateway {
            fix,
            sessions: Mutex::new(HashMap::new()),
            state: Mutex::new(ClientState::default()),
            notices: Mutex::new(Vec::new()),
            stats: Mutex::new(Stats::default()),
            next_id: Mutex::new(1),
            supervisors: Mutex::new(Vec::new()),
            attached: Mutex::new((Vec::new(), 0)),
            attached_cv: Condvar::new(),
        })
    }

    /// `Gateway::send_to`. `Err(true)`: the client is gone (`ClientGone`).
    fn send_to(self: &Arc<Self>, client: u32, msg: Msg, create: bool) -> Result<(), bool> {
        let tx = {
            let mut map = self.sessions.lock().unwrap();
            match map.get(&client) {
                Some(h) => h.tx.clone(),
                None if create => self.start(client, &mut map),
                None => return Err(true),
            }
        };
        tx.try_send(msg, MAILBOX)
            .map_err(|e| matches!(e, SendErr::Closed))
    }

    /// `Gateway::start`: the session task and its supervisor task.
    fn start(self: &Arc<Self>, client: u32, map: &mut HashMap<u32, Handle>) -> Arc<Mailbox> {
        let tx = Mailbox::new();
        let id = {
            let mut n = self.next_id.lock().unwrap();
            let id = *n;
            *n += 1;
            id
        };
        map.insert(client, Handle { id, tx: tx.clone() });
        self.stats.lock().unwrap().started += 1;
        let me = self.clone();
        let rx = tx.clone();
        let task = thread::spawn(move || {
            let ended = me.session(id, &rx);
            rx.drop_receiver();
            me.bump();
            ended
        });
        let shared = self.clone();
        let sup = thread::spawn(move || {
            let ended = task.join().unwrap();
            shared.supervise_end(client, id, ended);
        });
        self.supervisors.lock().unwrap().push(sup);
        tx
    }

    /// The supervisor's cleanup after `task.await` (review I10).
    fn supervise_end(&self, client: u32, id: u64, ended: Ended) {
        if self.fix.cleanup_under_lock {
            // Fixed: decide and clean up under the sessions lock, so a newer
            // session cannot be inserted (and attach) between the two.
            let mut map = self.sessions.lock().unwrap();
            let newer = match map.get(&client) {
                Some(h) if h.id == id => {
                    map.remove(&client);
                    false
                }
                Some(_) => true,
                None => false,
            };
            if !newer {
                self.remove_presence_and_grant();
            }
            drop(map);
        } else {
            let newer = {
                let mut map = self.sessions.lock().unwrap();
                match map.get(&client) {
                    Some(h) if h.id == id => {
                        map.remove(&client);
                        false
                    }
                    Some(_) => true,
                    None => false,
                }
            };
            if !newer {
                self.remove_presence_and_grant();
            }
        }
        self.stats.lock().unwrap().ended += 1;
        if let Ended::Panicked(why) = ended {
            self.note_failure(format!("{SESSION_FAILED}: client {client}: {why}"));
        }
        self.stats.lock().unwrap().supervised += 1;
        self.bump();
    }

    fn bump(&self) {
        self.attached.lock().unwrap().1 += 1;
        self.attached_cv.notify_all();
    }

    fn epoch(&self) -> u64 {
        self.attached.lock().unwrap().1
    }

    /// Blocks until something changed after `seen`.
    fn wait_change(&self, seen: u64) {
        let mut a = self.attached.lock().unwrap();
        while a.1 == seen {
            a = self.attached_cv.wait(a).unwrap();
        }
    }

    fn attached_other_than(&self, first: u64) -> bool {
        self.attached.lock().unwrap().0.iter().any(|i| *i != first)
    }

    /// `replicator.remove_ephemeral(&client)` then `grants.forget(&client)`.
    fn remove_presence_and_grant(&self) {
        let mut st = self.state.lock().unwrap();
        st.presence = None;
        drop(st);
        self.state.lock().unwrap().grant = None;
    }

    fn note_failure(&self, what: String) {
        {
            let mut s = self.stats.lock().unwrap();
            s.failed += 1;
            s.last_failure = Some(what.clone());
        }
        self.notices.lock().unwrap().push(what);
    }

    /// `Gateway::client_gone`: drops the map's sender. The plan keys it by
    /// the client address only; the fixed variant passes the session the
    /// closing link was bound to, so a late call for an old link cannot end
    /// the newer session.
    fn client_gone(&self, client: u32, session: u64) {
        let h = {
            let mut map = self.sessions.lock().unwrap();
            match map.get(&client) {
                Some(h) if !self.fix.gone_by_session || h.id == session => map.remove(&client),
                _ => None,
            }
        };
        if let Some(h) = h {
            h.tx.drop_sender();
        }
        self.bump();
    }

    /// `Session::run`, reduced to attach (presence and grant) and the
    /// testing-only crash.
    fn session(&self, id: u64, rx: &Mailbox) -> Ended {
        let mut attached = false;
        while let Some(m) = rx.recv() {
            match m {
                // A second attach is refused (`AlreadyAttached`).
                Msg::Attach if attached => {}
                Msg::Attach => {
                    attached = true;
                    // `set_ephemeral(name)`, then `token_with_expiry`.
                    self.state.lock().unwrap().presence = Some(id);
                    self.state.lock().unwrap().grant = Some(id);
                    self.attached.lock().unwrap().0.push(id);
                }
                Msg::Crash => return Ended::Panicked("a session crashed on purpose (test)"),
            }
            self.bump();
        }
        Ended::Clean
    }

    fn wait_attached(&self, n: usize) -> u64 {
        let mut a = self.attached.lock().unwrap();
        while a.0.len() < n {
            a = self.attached_cv.wait(a).unwrap();
        }
        a.0[n - 1]
    }

    fn join_supervisors(&self) -> usize {
        let hs: Vec<JoinHandle<()>> = std::mem::take(&mut *self.supervisors.lock().unwrap());
        let n = hs.len();
        for h in hs {
            h.join().unwrap();
        }
        n
    }
}

const CLIENT: u32 = 7;

#[derive(Clone, Copy)]
enum OldEnd {
    /// The wire layer saw the link go and called `client_gone`.
    LinkGone,
    /// The session panicked (`crash_session`, feature "testing").
    Panic,
    /// The session panicked, and the wire layer reports the old link gone
    /// later, possibly after the client reconnected on a new link.
    PanicThenGone,
}

/// Session 1 attaches; then it ends as `how` says while the client
/// reconnects (a new `StreamOpen` for the same client address).
fn reconnect(fix: GwFixes, how: OldEnd) {
    let gw = Gateway::new(fix);
    gw.send_to(CLIENT, Msg::Attach, true).ok().unwrap();
    let first = gw.wait_attached(1);

    let g = gw.clone();
    let crash = move || loop {
        // Retry while the mailbox is full; stop once the session is gone.
        let seen = g.epoch();
        match g.send_to(CLIENT, Msg::Crash, false) {
            Ok(()) | Err(true) => return,
            Err(false) => g.wait_change(seen),
        }
    };
    let g = gw.clone();
    let ender = thread::spawn(move || match how {
        OldEnd::LinkGone => g.client_gone(CLIENT, first),
        OldEnd::Panic => crash(),
        OldEnd::PanicThenGone => {
            crash();
            // The wire layer notices the old link later and reports it.
            g.client_gone(CLIENT, first);
        }
    });
    let g = gw.clone();
    let client = thread::spawn(move || {
        // The client retries its attach until a new session takes it: a
        // dead session's handle answers `ClientGone`, a live old one
        // refuses it (it is about to end), a full mailbox answers busy.
        loop {
            let seen = g.epoch();
            if g.attached_other_than(first) {
                return;
            }
            let _ = g.send_to(CLIENT, Msg::Attach, true);
            g.wait_change(seen);
        }
    });
    ender.join().unwrap();
    client.join().unwrap();
    let newest = gw.wait_attached(2);
    assert_ne!(newest, first);
    // Wait for the old session's supervisor to finish its whole cleanup
    // (it counts `ended` before it raises the notice).
    loop {
        let seen = gw.epoch();
        if gw.stats.lock().unwrap().supervised >= 1 {
            break;
        }
        gw.wait_change(seen);
    }
    {
        // Lock order as the supervisor: sessions, then the client state.
        let live = gw.sessions.lock().unwrap().get(&CLIENT).map(|h| h.id);
        let st = gw.state.lock().unwrap();
        assert_eq!(live, Some(newest), "the newest session owns the client");
        assert_eq!(
            st.presence,
            Some(newest),
            "the old supervisor removed the newer session's presence (I10)"
        );
        assert_eq!(
            st.grant,
            Some(newest),
            "the old supervisor forgot the newer session's grant (I10)"
        );
    }
    let failed = gw
        .notices
        .lock()
        .unwrap()
        .iter()
        .filter(|n| n.starts_with(SESSION_FAILED))
        .count();
    let panicked = matches!(how, OldEnd::Panic | OldEnd::PanicThenGone);
    assert_eq!(
        failed,
        usize::from(panicked),
        "exactly one {SESSION_FAILED} per panic, none otherwise"
    );
    assert_eq!(gw.stats.lock().unwrap().failed, u64::from(panicked));

    // Now the newest session ends with no newer one: its cleanup runs.
    gw.client_gone(CLIENT, newest);
    assert_eq!(gw.join_supervisors(), 2);
    let st = gw.state.lock().unwrap();
    assert_eq!(
        (st.presence, st.grant),
        (None, None),
        "with no newer session, the cleanup removes presence and grant"
    );
    let s = gw.stats.lock().unwrap();
    assert_eq!((s.started, s.ended), (2, 2));
    assert_eq!(s.last_failure.is_some(), panicked);
}

// ================================================= model (c): the held queue

/// A token bucket per remote on a virtual clock (governor's GCRA with
/// burst 1: one cell per `period` ticks).
struct Limiter {
    next_free: u64,
    period: u64,
}

impl Limiter {
    fn check(&mut self, now: u64) -> Result<(), u64> {
        if now >= self.next_free {
            self.next_free = now + self.period;
            Ok(())
        } else {
            Err(self.next_free - now)
        }
    }
}

#[derive(Default)]
struct HoldState {
    /// The session's mailbox (bounded; `deliver` answers busy when full).
    mailbox: VecDeque<u32>,
    clock: u64,
    /// The session waits for its timer (`sleep_until(wake)`) with nothing
    /// else to do; the clock thread then moves time to `due`.
    waiting_for: Option<u64>,
    idle: bool,
    accepted: Vec<u32>,
    dispatched: Vec<u32>,
    client_done: bool,
    stop: bool,
}

struct Hold {
    fixed: bool,
    st: Mutex<HoldState>,
    cv: Condvar,
}

const HOLD_MAILBOX: usize = 2;
const HELD_CAP: usize = 2;
const EVENTS: u32 = 6;

struct HoldSession {
    h: Arc<Hold>,
    limiter: Limiter,
    held: VecDeque<(u32, u64)>,
}

impl HoldSession {
    /// `Session::retry_held` (reliable part).
    fn retry_held(&mut self, now: u64) {
        while let Some((_, due)) = self.held.front() {
            if *due > now {
                break;
            }
            match self.limiter.check(now) {
                Ok(()) => {
                    let (ev, _) = self.held.pop_front().unwrap();
                    self.dispatch(ev);
                }
                Err(wait) => {
                    self.held.front_mut().unwrap().1 = now + wait;
                    break;
                }
            }
        }
    }

    /// The service's `dispatch_remote` receives the event.
    fn dispatch(&self, ev: u32) {
        self.h.st.lock().unwrap().dispatched.push(ev);
    }

    /// `Session::chunk` for a reliable event, then `over_rate`.
    fn chunk(&mut self, ev: u32, now: u64) {
        if self.h.fixed && !self.held.is_empty() {
            // Fixed: a reliable event never overtakes the ones already held.
            self.held.push_back((ev, now));
        } else {
            match self.limiter.check(now) {
                Ok(()) => self.dispatch(ev),
                Err(wait) => self.held.push_back((ev, now + wait)),
            }
        }
        assert!(
            self.held.len() <= HELD_CAP,
            "held {} reliable events, more than held_cap",
            self.held.len()
        );
    }

    /// `Session::run`: pump (the queue is always empty here: inbound
    /// events produce no output), then one biased `select!`.
    fn run(mut self) {
        loop {
            let now = self.h.st.lock().unwrap().clock;
            self.retry_held(now);
            let room = self.held.len() < HELD_CAP;
            let wake = self.held.front().map(|(_, due)| *due);
            let mut st = self.h.st.lock().unwrap();
            let msg = loop {
                if room && let Some(ev) = st.mailbox.pop_front() {
                    break Some(ev);
                }
                if wake.is_some_and(|w| st.clock >= w) {
                    break None;
                }
                if st.stop {
                    return;
                }
                st.waiting_for = wake;
                st.idle = wake.is_none() && st.mailbox.is_empty();
                self.h.cv.notify_all();
                st = self.h.cv.wait(st).unwrap();
                st.waiting_for = None;
                st.idle = false;
            };
            let now = st.clock;
            if let Some(ev) = msg {
                assert!(
                    self.held.len() < HELD_CAP,
                    "the session read its mailbox with held_cap events waiting"
                );
                st.accepted.push(ev);
                self.h.cv.notify_all();
                drop(st);
                self.chunk(ev, now);
            }
        }
    }
}

/// A client sends `EVENTS` reliable events, retrying each busy answer;
/// the remote allows one event per 2 ticks.
fn held_events(fixed: bool) {
    let h = Arc::new(Hold {
        fixed,
        st: Mutex::new(HoldState::default()),
        cv: Condvar::new(),
    });
    let s = HoldSession {
        h: h.clone(),
        limiter: Limiter {
            next_free: 0,
            period: 2,
        },
        held: VecDeque::new(),
    };
    let sess = thread::spawn(move || s.run());

    let hc = h.clone();
    let client = thread::spawn(move || {
        let mut busy = 0u32;
        for ev in 0..EVENTS {
            loop {
                let mut st = hc.st.lock().unwrap();
                if st.mailbox.len() < HOLD_MAILBOX {
                    st.mailbox.push_back(ev);
                    hc.cv.notify_all();
                    break;
                }
                // `h7/busy`: wait for room (the client honours retry_after).
                busy += 1;
                st = hc.cv.wait(st).unwrap();
                drop(st);
            }
        }
        let mut st = hc.st.lock().unwrap();
        st.client_done = true;
        hc.cv.notify_all();
        busy
    });

    // tokio's paused clock: time moves only when the session waits for its
    // timer, straight to the due instant.
    let hk = h.clone();
    let clock = thread::spawn(move || {
        let mut st = hk.st.lock().unwrap();
        loop {
            if st.stop {
                return;
            }
            if let Some(due) = st.waiting_for
                && st.clock < due
            {
                st.clock = due;
                hk.cv.notify_all();
            }
            st = hk.cv.wait(st).unwrap();
        }
    });

    {
        let mut st = h.st.lock().unwrap();
        while !(st.client_done && st.idle && st.mailbox.is_empty()) {
            st = h.cv.wait(st).unwrap();
        }
        st.stop = true;
        h.cv.notify_all();
    }
    client.join().unwrap();
    sess.join().unwrap();
    clock.join().unwrap();
    let st = h.st.lock().unwrap();
    let want: Vec<u32> = (0..EVENTS).collect();
    assert_eq!(st.accepted, want, "the session accepted every event");
    let mut sorted = st.dispatched.clone();
    sorted.sort_unstable();
    assert_eq!(
        sorted, want,
        "a held reliable event was dropped or dispatched twice"
    );
    assert_eq!(
        st.dispatched, st.accepted,
        "a reliable event overtook a held one (reliable events wait in order)"
    );
}

// ------------------------------------------------------------------ tests

#[test]
#[ignore = "port of Plan 8 Task 17: enable when server/gateway/src/session.rs lands"]
fn quick_reconnect_after_the_link_goes_keeps_the_new_presence() {
    explore(|| reconnect(GwFixes::ALL, OldEnd::LinkGone));
}

#[test]
#[ignore = "port of Plan 8 Task 17: enable when server/gateway/src/session.rs lands"]
fn a_panic_ends_only_that_session_with_one_notice() {
    explore(|| reconnect(GwFixes::ALL, OldEnd::Panic));
}

#[test]
#[ignore = "port of Plan 8 Task 17: enable when server/gateway/src/session.rs lands"]
fn a_panic_and_a_gone_link_raise_one_notice() {
    explore(|| reconnect(GwFixes::ALL, OldEnd::PanicThenGone));
}

#[test]
#[ignore = "port of Plan 8 Task 17: enable when server/gateway/src/session.rs lands"]
fn held_reliable_events_are_bounded_ordered_and_never_dropped() {
    explore(|| held_events(true));
}

/// Regression for finding G1: as written, the old supervisor decides
/// "no newer session" under the sessions lock but removes presence and
/// the grant after releasing it, so a reconnect in between loses both.
#[test]
#[ignore = "port of Plan 8 Task 17: enable when server/gateway/src/session.rs lands"]
fn plan_as_written_loses_the_new_presence_on_a_quick_reconnect() {
    let fix = GwFixes {
        cleanup_under_lock: false,
        ..GwFixes::ALL
    };
    expect_violation(move || reconnect(fix, OldEnd::LinkGone), "(I10)");
    expect_violation(move || reconnect(fix, OldEnd::Panic), "(I10)");
}

/// Regression for finding G3: as written, `client_gone` is keyed by the
/// client address only, so the old link's late report ends the newer
/// session the client reconnected to.
#[test]
#[ignore = "port of Plan 8 Task 17: enable when server/gateway/src/session.rs lands"]
fn plan_as_written_lets_a_late_client_gone_end_the_new_session() {
    let fix = GwFixes {
        gone_by_session: false,
        ..GwFixes::ALL
    };
    expect_violation(
        move || reconnect(fix, OldEnd::PanicThenGone),
        "newest session owns the client",
    );
}

/// The plan as written fails at least one supervision invariant.
#[test]
#[ignore = "port of Plan 8 Task 17: enable when server/gateway/src/session.rs lands"]
fn plan_as_written_is_not_clean() {
    assert!(violation(|| reconnect(GwFixes::PLAN, OldEnd::LinkGone), 200_000).is_some());
}

/// Regression for finding G2: as written, a new reliable event that finds
/// a free limiter cell is dispatched before the events already held.
#[test]
#[ignore = "port of Plan 8 Task 17: enable when server/gateway/src/session.rs lands"]
fn plan_as_written_lets_a_reliable_event_overtake_the_held_ones() {
    expect_violation(|| held_events(false), "overtook");
}
