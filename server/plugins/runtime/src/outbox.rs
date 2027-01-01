//! What a plugin's VM asks of the outside world. The VM never blocks on
//! it and never refuses for lack of room (spec 10.1: "Waiting replaces
//! refusing everywhere"): what does not fit waits in the VM's backlog until
//! the actor drains it. Only a runaway past `BACKLOG` is refused. Once the
//! host closes the outbox (it is stopping this incarnation), items are
//! dropped: nobody will read them.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use h7_services_api::pb::intents::{AskChoice, Intent, Target};
use h7_services_api::pb::plugins::{AccentKind, UiColor, UiNode, UiShow, UiSlot};
use tokio::sync::mpsc;

use crate::error::{INTERNAL, PLUGIN_FLOOD, thrown};

/// A request's id, unique within one plugin.
pub type CallId = u64;

/// The request a VM job is part of: the host's message id, as a number
/// (contract spec 8.5). The runtime only carries it.
pub type Trace = u128;

/// Items a plugin's outbox holds before `send` hands one back.
pub const OUTBOX: usize = 1024;

/// Items that wait inside the VM while the outbox is full. Only a plugin
/// that asks in a loop gets near it, so past it `post` throws
/// `h7/plugin_flood`. An [`Outgoing::Answer`], [`Outgoing::Page`] or
/// [`Outgoing::Completed`] is never refused: it waits past the cap.
pub const BACKLOG: usize = 4096;

/// Why an exported call this VM served failed (spec 10.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerError {
    pub code: String,
    pub message: String,
    pub next: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outgoing {
    /// A unary call to a schema service: `request` is the encoded `<Call>Request`.
    /// `at` is None for the service's actor at `<node>/svc/<key>`, else the
    /// address of the one actor it goes to (`Thread:At(thread)`).
    /// `trace` is the request of the job that made it (`set_trace`).
    Call {
        id: CallId,
        service: &'static str,
        method: &'static str,
        request: Vec<u8>,
        at: Option<String>,
        trace: Option<Trace>,
    },
    /// A stream call; `at` and `trace` as for `Call`.
    Open {
        id: CallId,
        service: &'static str,
        method: &'static str,
        request: Vec<u8>,
        at: Option<String>,
        trace: Option<Trace>,
    },
    /// Close the stream `id` early.
    Close { id: CallId },
    /// Start delivering a service event to this plugin.
    Subscribe {
        service: &'static str,
        event: &'static str,
    },
    /// `Threads.Events:Connect` (plugin API v3 8.5): deliver the thread
    /// events that match to connection `id`, through `events::deliver`.
    /// `kinds` are log kinds (empty: every kind); `thread` is one thread's
    /// address (None: every thread).
    ThreadEvents {
        id: CallId,
        kinds: Vec<String>,
        thread: Option<String>,
    },
    /// Stop delivering to thread event connection `id`.
    ThreadEventsOff { id: CallId },
    /// Call another plugin's exported function; `args` is a JSON array.
    Invoke {
        id: CallId,
        plugin: String,
        function: String,
        args: String,
        depth: u32,
    },
    /// Fetch another plugin's export list.
    Exports { id: CallId, plugin: String },
    /// Wake this plugin after `after` with timer `id`.
    Timer { id: CallId, after: Duration },
    /// One of the plugin's UI mounts (spec 9.6) changed, whole: `mount`
    /// None = it was taken down. A panel (`UI:SetPanel`) goes out as a
    /// mount too, its id starting with `ui::PANEL_PREFIX`. Sent only when it differs from the last
    /// one sent for `id`. Boxed: it is far larger than the other items,
    /// and `send` hands items back by value.
    Mount {
        id: String,
        mount: Option<Box<MountOut>>,
    },
    /// One of the plugin's accents (spec 9.6) changed, whole: `accent`
    /// None = it was removed. Sent only when it differs from the last one
    /// sent for `id`.
    Accent {
        id: String,
        accent: Option<Box<AccentOut>>,
    },
    /// The answer to the incoming `plugin.invoke` the host numbered `id`:
    /// the JSON result, or the error.
    Answer {
        id: CallId,
        result: Result<String, AnswerError>,
    },
    /// The answer to the incoming `plugin.ask_page` the host numbered
    /// `id`: one page of a paged ask's choices, or the error.
    Page {
        id: CallId,
        result: Result<crate::ui::intent::Page, AnswerError>,
    },
    /// The answer to the incoming `plugin.complete` the host numbered
    /// `id`: the choices a command argument completes to, or the error.
    Completed {
        id: CallId,
        result: Result<Vec<AskChoice>, AnswerError>,
    },
    /// An intent for a window (contract spec 5.5): the host checks it,
    /// stamps its id and sender, and delivers it to `target`. Boxed, as
    /// `Mount` is.
    Emit { intent: Box<Intent>, target: Target },
    /// An ask (`inv:Ask`, `UI:Ask`): the host opens its Prompt node, fills
    /// `ask.prompt`, delivers it, and answers ask `id` with
    /// `ui::intent::answered`. `client` is the window it pops up in.
    Ask {
        id: CallId,
        intent: Box<Intent>,
        target: Target,
        client: Option<String>,
    },
}

/// A mount as the plugin host writes it to `plugin/<name>/ui/<id>`: the
/// `Mount` node's props. `target` and `at` are only set for the
/// decoration and card slots, `show` only for screen.
#[derive(Debug, Clone, PartialEq)]
pub struct MountOut {
    pub slot: UiSlot,
    pub show: UiShow,
    pub title: String,
    pub order: f64,
    pub target: String,
    pub at: u64,
    /// The one window that draws it (`h7://<owner>/<node>/client/<id>`);
    /// empty for every window (contract spec 5.4).
    pub client: String,
    /// The tree in pre-order; empty when the mount never drew one and
    /// `problem` says why.
    pub nodes: Vec<UiNode>,
    /// Why the latest draw failed; empty when `nodes` is the latest tree.
    pub problem: String,
}

/// An accent as the plugin host writes it to `plugin/<name>/accent/<id>`.
#[derive(Debug, Clone, PartialEq)]
pub struct AccentOut {
    pub kind: AccentKind,
    pub label: String,
    /// palette: one colour per tone, in tone order.
    pub colors: Vec<UiColor>,
    /// words: the working-line words.
    pub words: Vec<String>,
}

/// The request the running job is part of (app data).
struct Current(Option<Trace>);

/// Sets the request the next calls this VM makes are part of. The host
/// sets it around each job and clears it after, so a call made later, by
/// a task the job left waiting, carries the trace of the job that wakes it.
pub fn set_trace(lua: &mlua::Lua, trace: Option<Trace>) {
    lua.set_app_data(Current(trace));
}

/// The request the running job is part of, if the host set one.
pub fn trace(lua: &mlua::Lua) -> Option<Trace> {
    lua.app_data_ref::<Current>().and_then(|c| c.0)
}

enum Offer {
    Sent,
    Full(Outgoing),
    Closed,
}

/// What waits in the VM while the outbox is full (app data).
#[derive(Default)]
struct Backlog(RefCell<VecDeque<Outgoing>>);

#[derive(Clone, Debug)]
pub struct Outbox {
    tx: mpsc::Sender<Outgoing>,
    next: Arc<AtomicU64>,
}

impl Outbox {
    pub fn channel(cap: usize) -> (Outbox, mpsc::Receiver<Outgoing>) {
        let (tx, rx) = mpsc::channel(cap.max(1));
        (
            Outbox {
                tx,
                next: Arc::new(AtomicU64::new(1)),
            },
            rx,
        )
    }

    pub fn next_id(&self) -> CallId {
        self.next.fetch_add(1, Ordering::Relaxed)
    }

    pub fn send(&self, out: Outgoing) -> Result<(), Outgoing> {
        self.tx.try_send(out).map_err(|e| match e {
            mpsc::error::TrySendError::Full(out) | mpsc::error::TrySendError::Closed(out) => out,
        })
    }

    /// `send`, telling a full outbox (keep the item) from a closed one
    /// (drop it).
    fn offer(&self, out: Outgoing) -> Offer {
        match self.tx.try_send(out) {
            Ok(()) => Offer::Sent,
            Err(mpsc::error::TrySendError::Full(out)) => Offer::Full(out),
            Err(mpsc::error::TrySendError::Closed(_)) => Offer::Closed,
        }
    }

    pub fn install(self, lua: &mlua::Lua) {
        lua.set_app_data(self);
        lua.set_app_data(Backlog::default());
    }

    pub fn of(lua: &mlua::Lua) -> mlua::Result<Outbox> {
        lua.app_data_ref::<Outbox>()
            .map(|o| o.clone())
            .ok_or_else(|| thrown(INTERNAL, "this VM has no outbox"))
    }

    /// Sends `out`, or keeps it in the backlog when the outbox is full
    /// (spec 10.1: waiting, not refusing). Order holds: once anything
    /// waits, later items wait behind it. A closed outbox (the host is
    /// stopping this incarnation) drops `out` and the backlog: nobody
    /// will read them, and the plugin is not told it asks in a loop.
    pub fn post(lua: &mlua::Lua, out: Outgoing) -> mlua::Result<()> {
        let outbox = Outbox::of(lua)?;
        let backlog = lua
            .app_data_ref::<Backlog>()
            .ok_or_else(|| thrown(INTERNAL, "this VM has no backlog"))?;
        let mut waiting = backlog.0.borrow_mut();
        if outbox.tx.is_closed() {
            waiting.clear();
            return Ok(());
        }
        if waiting.is_empty() {
            match outbox.offer(out) {
                Offer::Sent | Offer::Closed => {}
                Offer::Full(back) => waiting.push_back(back),
            }
            return Ok(());
        }
        // An answer is owed, not asked for: the host bounds the calls a
        // plugin serves, so an answer always waits, in order.
        if waiting.len() >= BACKLOG
            && !matches!(
                out,
                Outgoing::Answer { .. } | Outgoing::Page { .. } | Outgoing::Completed { .. }
            )
        {
            return Err(thrown(
                PLUGIN_FLOOD,
                format!("the plugin has {BACKLOG} requests waiting; it is asking in a loop"),
            ));
        }
        waiting.push_back(out);
        Ok(())
    }

    /// Moves waiting items into the outbox, oldest first, while it has
    /// room. The actor calls it after every letter. Returns how many wait.
    /// A closed outbox drops them all.
    pub fn drain(lua: &mlua::Lua) -> mlua::Result<usize> {
        let outbox = Outbox::of(lua)?;
        let backlog = lua
            .app_data_ref::<Backlog>()
            .ok_or_else(|| thrown(INTERNAL, "this VM has no backlog"))?;
        let mut waiting = backlog.0.borrow_mut();
        while let Some(out) = waiting.pop_front() {
            match outbox.offer(out) {
                Offer::Sent => {}
                Offer::Full(back) => {
                    waiting.push_front(back);
                    break;
                }
                Offer::Closed => waiting.clear(),
            }
        }
        Ok(waiting.len())
    }
}
