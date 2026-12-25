#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Cause spans across real actor hops (spec 10.3): tokio tasks with bounded
//! mailboxes on a multi-thread runtime, each handler `.instrument()`ed with
//! the span `CauseSpans::span` makes for its envelope, awaiting, hopping to
//! a blocking thread and sending the next envelopes to other actors.
//!
//! The kernel router does not call `CauseSpans` yet (Plan 1B), so the
//! actors here stand in for it.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use h7_trace::cause::{CauseSpans, trace_id_of, tree_root};
use opentelemetry::trace::{SpanId, TraceId, TracerProvider as _};
use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider, SpanData};
use tokio::sync::mpsc;
use tracing::instrument::WithSubscriber as _;
use tracing::{Dispatch, Instrument as _, Span};
use tracing_subscriber::layer::SubscriberExt;

const THREAD: &str = "h7://you/laptop/thread/42";
const OTHER: &str = "h7://you/laptop/thread/43";
const ACTORS: usize = 6;
const MAILBOX: usize = 4;
const WORKERS: usize = 4;
/// What a blocking hop names the span it makes below the envelope's.
const BLOCKING: &str = "blocking";
/// The fields a span may carry that tracing-opentelemetry adds itself
/// (location, thread, target, timings). Anything else must be an h7 id.
const LIBRARY_KEYS: &[&str] = &[
    "code.file.path",
    "code.module.name",
    "code.line.number",
    "thread.id",
    "thread.name",
    "target",
    "level",
    "busy_ns",
    "idle_ns",
];
const H7_KEYS: [&str; 3] = ["h7.msg_id", "h7.cause", "h7.tree"];

type MsgId = [u8; 16];

/// What to send once a message is handled: the tree of messages it causes.
#[derive(Clone, Debug)]
struct Plan {
    to: String,
    name: &'static str,
    payload: String,
    next: Vec<Plan>,
}

impl Plan {
    fn new(to: &str, name: &'static str, next: Vec<Plan>) -> Plan {
        Plan {
            to: to.to_owned(),
            name,
            payload: String::new(),
            next,
        }
    }

    fn count(&self) -> usize {
        1 + self.next.iter().map(Plan::count).sum::<usize>()
    }
}

struct Envelope {
    id: MsgId,
    cause: Option<MsgId>,
    to: String,
    name: &'static str,
    payload: String,
    next: Vec<Plan>,
    /// Held while the message is queued or handled: the run is over when
    /// every clone is dropped and the channel closes.
    live: Option<mpsc::Sender<()>>,
}

/// One handled message, as the actor saw it.
#[derive(Clone, Debug)]
struct Handled {
    id: MsgId,
    cause: Option<MsgId>,
    tree: String,
    /// `Span::current()` was the envelope's span after every await.
    current_held: bool,
}

struct System {
    mailboxes: Vec<mpsc::Sender<Envelope>>,
    causes: CauseSpans,
    next_id: AtomicU64,
    log: Mutex<Vec<Handled>>,
    /// The most entries the cache held, read after every `span()`.
    max_len: AtomicUsize,
}

impl System {
    fn mint(&self) -> MsgId {
        let n = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut id = [0u8; 16];
        id[0] = 1;
        id[8..].copy_from_slice(&n.to_be_bytes());
        id
    }

    /// The actor a message goes to: consecutive ids land on different
    /// actors, so every hop crosses a mailbox.
    fn actor_of(id: &MsgId) -> usize {
        let n = u64::from_be_bytes(id[8..].try_into().unwrap());
        (n % ACTORS as u64) as usize
    }

    async fn send(&self, plan: Plan, cause: Option<MsgId>, live: mpsc::Sender<()>) {
        let id = self.mint();
        let envelope = Envelope {
            id,
            cause,
            to: plan.to,
            name: plan.name,
            payload: plan.payload,
            next: plan.next,
            live: Some(live),
        };
        if self.mailboxes[System::actor_of(&id)]
            .send(envelope)
            .await
            .is_err()
        {
            panic!("an actor stopped while the run was live");
        }
    }
}

/// `tokio::spawn`, keeping the caller's subscriber: worker threads have no
/// default one.
fn spawn<F>(f: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let dispatch = tracing::dispatcher::get_default(Dispatch::clone);
    tokio::spawn(f.with_subscriber(dispatch))
}

async fn actor(mut mailbox: mpsc::Receiver<Envelope>, system: Weak<System>) {
    while let Some(mut envelope) = mailbox.recv().await {
        let system = system.upgrade().expect("the run is live");
        let span = system.causes.span(
            envelope.id,
            envelope.cause,
            tree_root(&envelope.to),
            envelope.name,
        );
        system
            .max_len
            .fetch_max(system.causes.len(), Ordering::Relaxed);
        // The handler runs as its own task, so a full mailbox never stalls
        // this loop and actors sending to each other cannot deadlock.
        let live = envelope.live.take().expect("a queued message is live");
        spawn(async move {
            let handler = handle(envelope, Arc::clone(&system), live.clone());
            handler.instrument(span).await;
            // Dropped only after the span has closed (and been exported):
            // the run waits on this.
            drop(live);
        });
    }
}

async fn handle(envelope: Envelope, system: Arc<System>, live: mpsc::Sender<()>) {
    let span = Span::current();
    let mut current_held = !span.is_none();
    // Jitter, so hops interleave differently on every run.
    let jitter = envelope.id[15] % 4;
    if jitter == 0 {
        tokio::task::yield_now().await;
    } else {
        tokio::time::sleep(Duration::from_micros(u64::from(jitter) * 20)).await;
    }
    current_held &= Span::current().id() == span.id();

    // A tool call on a blocking thread: its span is a child of ours.
    let dispatch = tracing::dispatcher::get_default(Dispatch::clone);
    let parent = span.clone();
    let input = envelope.payload;
    tokio::task::spawn_blocking(move || {
        tracing::dispatcher::with_default(&dispatch, || {
            let work = tracing::info_span!(parent: &parent, "blocking");
            work.in_scope(|| std::hint::black_box(input.len()));
        });
    })
    .await
    .unwrap();
    current_held &= Span::current().id() == span.id();

    for plan in envelope.next {
        system.send(plan, Some(envelope.id), live.clone()).await;
    }
    current_held &= Span::current().id() == span.id();

    system.log.lock().unwrap().push(Handled {
        id: envelope.id,
        cause: envelope.cause,
        tree: tree_root(&envelope.to).to_owned(),
        current_held,
    });
}

/// What a run left behind.
struct Run {
    spans: Vec<SpanData>,
    log: Vec<Handled>,
    max_len: usize,
    len: usize,
}

/// The in-memory OTel setup of tests/cause.rs, on a multi-thread runtime:
/// starts the actors, sends every root (with its cause), waits until every
/// message caused by them is handled, stops the actors and flushes.
fn run(capacity: usize, roots: Vec<(Plan, Option<MsgId>)>) -> Run {
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    let subscriber = tracing_subscriber::registry()
        .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("test")));
    let dispatch = Dispatch::new(subscriber);

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(WORKERS)
        .enable_time()
        .build()
        .unwrap();
    let expected: usize = roots.iter().map(|(plan, _)| plan.count()).sum();
    let (log, max_len, len) = runtime.block_on(
        async move {
            let mut receivers = Vec::new();
            let mut mailboxes = Vec::new();
            for _ in 0..ACTORS {
                let (tx, rx) = mpsc::channel(MAILBOX);
                mailboxes.push(tx);
                receivers.push(rx);
            }
            let system = Arc::new(System {
                mailboxes,
                causes: CauseSpans::new(capacity),
                next_id: AtomicU64::new(1),
                log: Mutex::new(Vec::new()),
                max_len: AtomicUsize::new(0),
            });
            let actors: Vec<_> = receivers
                .into_iter()
                .map(|rx| spawn(actor(rx, Arc::downgrade(&system))))
                .collect();

            let (live, mut done) = mpsc::channel::<()>(1);
            // Roots go in from their own tasks, all at once.
            let senders: Vec<_> = roots
                .into_iter()
                .map(|(plan, cause)| {
                    let (system, live) = (Arc::clone(&system), live.clone());
                    spawn(async move { system.send(plan, cause, live).await })
                })
                .collect();
            drop(live);
            for sender in senders {
                sender.await.unwrap();
            }
            tokio::time::timeout(Duration::from_secs(120), done.recv())
                .await
                .expect("every message is handled");

            let log = std::mem::take(&mut *system.log.lock().unwrap());
            let max_len = system.max_len.load(Ordering::Relaxed);
            let len = system.causes.len();
            // The last strong ref: the mailboxes close and the actors stop.
            drop(system);
            for actor in actors {
                tokio::time::timeout(Duration::from_secs(30), actor)
                    .await
                    .expect("actors stop once the mailboxes close")
                    .unwrap();
            }
            (log, max_len, len)
        }
        .with_subscriber(dispatch),
    );
    drop(runtime);
    provider.force_flush().unwrap();
    let spans = exporter.get_finished_spans().unwrap();
    assert_eq!(log.len(), expected, "every planned message was handled");
    Run {
        spans,
        log,
        max_len,
        len,
    }
}

fn hex(id: &MsgId) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}

fn attr(span: &SpanData, key: &str) -> Option<String> {
    span.attributes
        .iter()
        .find(|kv| kv.key.as_str() == key)
        .map(|kv| kv.value.as_str().into_owned())
}

fn stand_in(cause: &MsgId) -> SpanId {
    SpanId::from_bytes(cause[8..].try_into().unwrap())
}

/// How a span's parent may be found when its cause is a local message.
#[derive(Clone, Copy, PartialEq)]
enum Parents {
    /// The cache keeps every cause: the parent is the cause's span.
    Exact,
    /// The cache is small: the cause's span, or its stand-in once evicted.
    ExactOrStandIn,
}

impl Run {
    /// Envelope spans by message id (hex), each exported exactly once.
    fn envelopes(&self) -> HashMap<String, &SpanData> {
        let mut out = HashMap::new();
        for span in self.spans.iter().filter(|s| s.name != BLOCKING) {
            let id = attr(span, "h7.msg_id").expect("an envelope span has its id");
            assert!(
                out.insert(id.clone(), span).is_none(),
                "{id} exported twice"
            );
        }
        out
    }

    /// Every message of `tree` that was handled: one span, in the tree's
    /// trace, a child of its cause's span, with every await and the
    /// blocking hop inside it. Returns the tree's span ids.
    fn check_tree(&self, tree: &str, parents: Parents) -> HashSet<SpanId> {
        let envelopes = self.envelopes();
        let trace = trace_id_of(tree);
        let mut ids = HashSet::new();
        let handled: Vec<_> = self.log.iter().filter(|h| h.tree == tree).collect();
        assert!(!handled.is_empty(), "{tree} handled nothing");
        for h in &handled {
            let span = envelopes[&hex(&h.id)];
            assert!(
                h.current_held,
                "{} lost its span across an await",
                hex(&h.id)
            );
            assert_eq!(attr(span, "h7.tree").as_deref(), Some(tree));
            assert_eq!(span.span_context.trace_id(), trace, "{}", hex(&h.id));
            assert!(ids.insert(span.span_context.span_id()), "span id reused");
            let Some(cause) = h.cause else {
                assert_eq!(attr(span, "h7.cause").as_deref(), Some(""));
                continue;
            };
            assert_eq!(attr(span, "h7.cause"), Some(hex(&cause)));
            match envelopes.get(&hex(&cause)) {
                Some(cause_span) => {
                    let exact = span.parent_span_id == cause_span.span_context.span_id();
                    let evicted = span.parent_span_id == stand_in(&cause);
                    assert!(
                        exact || (parents == Parents::ExactOrStandIn && evicted),
                        "{} is not a child of its cause {}",
                        hex(&h.id),
                        hex(&cause)
                    );
                }
                // A cause this node never handled: the stand-in parent.
                None => assert_eq!(span.parent_span_id, stand_in(&cause)),
            }
        }
        // The blocking hops are children of envelope spans of this tree.
        let blocking = self
            .spans
            .iter()
            .filter(|s| s.name == BLOCKING && s.span_context.trace_id() == trace);
        let mut hops = 0;
        for span in blocking {
            assert!(ids.contains(&span.parent_span_id), "orphan blocking span");
            hops += 1;
        }
        assert_eq!(hops, handled.len(), "one blocking hop per message");
        ids
    }

    fn traces(&self) -> HashSet<TraceId> {
        self.spans
            .iter()
            .map(|s| s.span_context.trace_id())
            .collect()
    }
}

/// `hops` messages in a line, alternating between the thread and its
/// agents, each caused by the one before.
fn chain(tree: &str, hops: usize) -> Plan {
    let mut plan: Option<Plan> = None;
    for n in (0..hops).rev() {
        let to = if n % 2 == 0 {
            tree.to_owned()
        } else {
            format!("{tree}/agent/{}", n % 8 + 1)
        };
        plan = Some(Plan::new(&to, "hop", plan.into_iter().collect()));
    }
    plan.unwrap()
}

/// A user's send to the thread, eight subagents, three tool calls each,
/// and every tool call's result back to the thread.
fn subagent_tree(tree: &str) -> Plan {
    let agents = (1..=8)
        .map(|a| {
            let agent = format!("{tree}/agent/{a}");
            let tools = (1..=3)
                .map(|t| {
                    let result = Plan::new(tree, "result", Vec::new());
                    Plan::new(&format!("{agent}/tool/{t}"), "tool", vec![result])
                })
                .collect();
            Plan::new(&agent, "subagent", tools)
        })
        .collect();
    Plan::new(tree, "send", agents)
}

// (a)
#[test]
fn a_chain_of_fifty_hops_is_one_line_in_the_thread_s_trace() {
    let run = run(1024, vec![(chain(THREAD, 50), None)]);
    assert_eq!(run.log.len(), 50);
    let ids = run.check_tree(THREAD, Parents::Exact);
    assert_eq!(ids.len(), 50);
    assert_eq!(run.traces(), HashSet::from([trace_id_of(THREAD)]));
    // A line: one root, and every other span is the parent of exactly one.
    let envelopes = run.envelopes();
    let roots = envelopes
        .values()
        .filter(|s| !ids.contains(&s.parent_span_id))
        .count();
    assert_eq!(roots, 1);
    let mut children: HashMap<SpanId, usize> = HashMap::new();
    for s in envelopes.values() {
        *children.entry(s.parent_span_id).or_default() += 1;
    }
    assert!(children.values().all(|&n| n == 1), "{children:?}");
}

// (b)
#[test]
fn subagents_tool_calls_and_fan_in_are_one_trace() {
    let run = run(1024, vec![(subagent_tree(THREAD), None)]);
    assert_eq!(run.log.len(), 1 + 8 + 24 + 24);
    run.check_tree(THREAD, Parents::Exact);
    assert_eq!(run.traces(), HashSet::from([trace_id_of(THREAD)]));
    let envelopes = run.envelopes();
    let by_span: HashMap<SpanId, &SpanData> = envelopes
        .values()
        .map(|s| (s.span_context.span_id(), *s))
        .collect();
    // Every result back in the thread hangs off a tool call, which hangs
    // off a subagent, which hangs off the send.
    for result in envelopes.values().filter(|s| s.name == "result") {
        let tool = by_span[&result.parent_span_id];
        assert_eq!(tool.name, "tool");
        let agent = by_span[&tool.parent_span_id];
        assert_eq!(agent.name, "subagent");
        assert_eq!(by_span[&agent.parent_span_id].name, "send");
    }
}

// (c)
#[test]
fn two_threads_on_the_same_actors_stay_two_traces() {
    let run = run(
        1024,
        vec![
            (chain(THREAD, 40), None),
            (subagent_tree(THREAD), None),
            (chain(OTHER, 40), None),
            (subagent_tree(OTHER), None),
        ],
    );
    let a = run.check_tree(THREAD, Parents::Exact);
    let b = run.check_tree(OTHER, Parents::Exact);
    assert!(a.is_disjoint(&b));
    assert_eq!(
        run.traces(),
        HashSet::from([trace_id_of(THREAD), trace_id_of(OTHER)])
    );
    // No span of one thread has a parent among the other's.
    for span in &run.spans {
        let theirs = if span.span_context.trace_id() == trace_id_of(THREAD) {
            &b
        } else {
            &a
        };
        assert!(!theirs.contains(&span.parent_span_id), "cross link");
    }
}

// (d)
#[test]
fn a_cause_from_another_node_gets_a_stand_in_in_the_tree_s_trace() {
    let mut remote = [0u8; 16];
    remote[0] = 2;
    remote[8..].copy_from_slice(&[0xee, 0xdd, 0xcc, 0xbb, 0xaa, 0x99, 0x88, 0x77]);
    let tree = Plan::new(
        &format!("{THREAD}/agent/3"),
        "remote reply",
        vec![chain(THREAD, 5)],
    );
    let run = run(1024, vec![(tree, Some(remote))]);
    run.check_tree(THREAD, Parents::Exact);
    let envelopes = run.envelopes();
    let first = envelopes
        .values()
        .find(|s| s.name == "remote reply")
        .unwrap();
    assert_eq!(first.span_context.trace_id(), trace_id_of(THREAD));
    assert_eq!(first.parent_span_id, stand_in(&remote));
    assert_eq!(run.traces(), HashSet::from([trace_id_of(THREAD)]));
}

// (e)
#[test]
fn a_small_cache_over_a_thousand_hops_falls_back_to_stand_ins() {
    const CAPACITY: usize = 8;
    // 25 chains of 40 at once: far more live causes than the cache holds.
    let roots = (0..25).map(|_| (chain(THREAD, 40), None)).collect();
    let run = run(CAPACITY, roots);
    assert_eq!(run.log.len(), 1000);
    run.check_tree(THREAD, Parents::ExactOrStandIn);
    assert_eq!(run.traces(), HashSet::from([trace_id_of(THREAD)]));
    assert!(
        run.max_len <= CAPACITY,
        "the cache held {} of {CAPACITY}",
        run.max_len
    );
    assert!(run.len <= CAPACITY && run.len > 0, "{} entries", run.len);
    // How many parents were stand-ins for an evicted cause (it varies by
    // run): `-- --nocapture` shows it.
    let envelopes = run.envelopes();
    let evicted = run
        .log
        .iter()
        .filter_map(|h| Some((envelopes[&hex(&h.id)], envelopes[&hex(&h.cause?)])))
        .filter(|(span, cause)| span.parent_span_id != cause.span_context.span_id())
        .count();
    println!("stand-ins for evicted causes: {evicted} of 1000");
}

// (f)
#[test]
fn spans_carry_ids_and_never_the_payload() {
    const SECRET: &str = "sk-PLANTED-payload-7c1e";
    let mut tree = subagent_tree(THREAD);
    fn plant(plan: &mut Plan) {
        plan.payload = format!("tool input {SECRET} for {}", plan.to);
        plan.next.iter_mut().for_each(plant);
    }
    plant(&mut tree);
    let run = run(1024, vec![(tree, None)]);
    run.check_tree(THREAD, Parents::Exact);
    for span in &run.spans {
        assert!(!span.name.contains(SECRET));
        assert!(span.events.is_empty(), "no events on {}", span.name);
        for kv in &span.attributes {
            let value = kv.value.as_str();
            assert!(!value.contains(SECRET), "{} = {value}", kv.key);
        }
        let h7: HashSet<&str> = span
            .attributes
            .iter()
            .map(|kv| kv.key.as_str())
            .filter(|k| !LIBRARY_KEYS.contains(k))
            .collect();
        if span.name == BLOCKING {
            assert!(h7.is_empty(), "{h7:?}");
        } else {
            assert_eq!(h7, HashSet::from(H7_KEYS), "on {}", span.name);
        }
    }
}

// (g)
#[test]
fn sixteen_trees_at_once_each_stand_alone() {
    let trees: Vec<String> = (100..116)
        .map(|n| format!("h7://you/laptop/thread/{n}"))
        .collect();
    let roots = trees
        .iter()
        .enumerate()
        .map(|(i, tree)| {
            let plan = if i % 2 == 0 {
                subagent_tree(tree)
            } else {
                chain(tree, 30)
            };
            (plan, None)
        })
        .collect();
    let run = run(4096, roots);
    let mut all = HashSet::new();
    for tree in &trees {
        let ids = run.check_tree(tree, Parents::Exact);
        assert!(all.is_disjoint(&ids), "{tree} shares spans");
        all.extend(ids);
    }
    let expected: HashSet<TraceId> = trees.iter().map(|t| trace_id_of(t)).collect();
    assert_eq!(run.traces(), expected);
}
