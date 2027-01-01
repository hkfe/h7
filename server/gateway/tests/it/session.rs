#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 8 Task 17: session actors, the prompt desk and supervision. Every
//! test runs on tokio's paused clock: sessions, rate limits and the desk
//! all keep tokio time, so waits advance only when everything is idle.

use crate::warden_support;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use h7_gateway::codec::{GatewayClassify, busy_of, encode, pb};
use h7_gateway::gateway::{Gateway, GatewayDeps};
use h7_gateway::grants::{ClientGrants, gateway_limits};
use h7_gateway::kinds::{TreeKinds, node_types};
use h7_gateway::link::{ClientLink, LinkError, NoClassify, ServerLink};
use h7_gateway::remotes::RemoteServices;
use h7_gateway::{GatewayConfig, GatewayError};
use h7_identity::Tools;
use h7_kernel::{Address, Envelope, Kind, LogEntry, MsgId};
use h7_services_api::registry;
use h7_statetree::Value;
use h7_statetree::derive::{DeriveError, Deriver, Derivers, Tx};
use h7_statetree::replicator::{Replicator, ReplicatorConfig, TracingNotices};
use h7_statetree::source::MemSource;
use h7_statetree::traits::TreeRead;
use h7_warden::Origin;
use prost::Message;
use warden_support::*;

use pb::common as c;
use pb::gateway as g;

const T1: &str = "h7://you/laptop/thread/1";
const OTHER: &str = "h7://you/laptop/client/desk-1";

/// status: payload is the text. usage: 8 bytes LE tokens.
struct Status;
impl Deriver for Status {
    fn kinds(&self) -> &'static [&'static str] {
        &["status", "usage"]
    }
    fn rules(&self) -> u32 {
        1
    }
    fn derive(&self, t: &Address, e: &LogEntry, tx: &mut Tx<'_>) -> Result<(), DeriveError> {
        if e.kind == "status" {
            tx.set(
                t,
                "status",
                String::from_utf8_lossy(&e.payload).into_owned(),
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

#[derive(Default)]
struct Link {
    got: Mutex<Vec<Envelope>>,
    busy: AtomicBool,
}

impl ClientLink for Link {
    fn send(&self, env: Envelope) -> Result<(), LinkError> {
        if self.busy.load(Ordering::SeqCst) {
            return Err(LinkError::Busy(Duration::from_millis(5)));
        }
        self.got.lock().unwrap().push(env);
        Ok(())
    }
}

#[derive(Default)]
struct Server {
    got: Mutex<Vec<Envelope>>,
    down: AtomicBool,
}

impl ServerLink for Server {
    fn send(&self, env: Envelope) -> Result<(), LinkError> {
        if self.down.load(Ordering::SeqCst) {
            return Err(LinkError::Down);
        }
        self.got.lock().unwrap().push(env);
        Ok(())
    }
}

struct H {
    gw: Gateway,
    w: W,
    src: Arc<MemSource>,
    rep: Replicator,
    link: Arc<Link>,
    server: Arc<Server>,
    clock: Arc<AtomicU64>,
    grants: Arc<h7_gateway::grants::ClientGrants>,
    classify: GatewayClassify,
}

fn harness(tools: Tools, tweak: impl FnOnce(&mut GatewayConfig)) -> H {
    let w = warden();
    let src = MemSource::new();
    let mut d = Derivers::new();
    d.add(Arc::new(TreeKinds));
    d.add(Arc::new(Status));
    let rep = Replicator::new(
        node_types().unwrap(),
        d,
        src.clone(),
        ReplicatorConfig::default(),
    );
    rep.spawn();
    let mut config = GatewayConfig::new(&a("h7://you/laptop")).unwrap();
    tweak(&mut config);
    let clock = Arc::new(AtomicU64::new(NOW_MS));
    let c = clock.clone();
    let grants = Arc::new(grants(&w, tools));
    let link = Arc::new(Link::default());
    let server = Arc::new(Server::default());
    let gw = Gateway::new(GatewayDeps {
        config,
        replicator: rep.clone(),
        source: src.clone(),
        warden: w.warden.clone(),
        clients: link.clone(),
        server: server.clone(),
        grants: grants.clone(),
        own_grant: Arc::new(ClientGrants::new(
            w.node_key.clone(),
            gateway_limits(OWNER),
            Duration::from_secs(3600),
        )),
        services: RemoteServices::new(),
        notices: Arc::new(TracingNotices),
        clock: Arc::new(move || c.load(Ordering::SeqCst)),
    })
    .unwrap();
    gw.spawn();
    let classify = gw.classify();
    H {
        gw,
        w,
        src,
        rep,
        link,
        server,
        clock,
        grants,
        classify,
    }
}

async fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    for _ in 0..500 {
        if let Some(x) = f() {
            return x;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}

impl H {
    fn now(&self) -> u64 {
        self.clock.load(Ordering::SeqCst)
    }

    fn send(
        &self,
        from: &str,
        kind: Kind,
        payload: Bytes,
        cause: Option<MsgId>,
    ) -> Result<MsgId, GatewayError> {
        let mut env = Envelope::new(kind, a(from), a(GATEWAY), payload);
        if let Some(c) = cause {
            env = env.caused_by(c);
        }
        let id = env.id;
        let env = self.grants.stamp(env, self.now()).unwrap();
        let checked = self
            .w
            .warden
            .check_envelope(env, Origin::Local, &self.classify, self.now())
            .map_err(|r| GatewayError::Refused {
                code: r.code(),
                message: r.to_string(),
            })?;
        self.gw.deliver(checked)?;
        Ok(id)
    }

    fn open(&self, from: &str, method: &str, args: impl Message) -> MsgId {
        let call = c::Call {
            target: Some(c::call::Target::Method(method.into())),
            args: args.encode_to_vec(),
        };
        self.send(from, Kind::StreamOpen, encode(&call), None)
            .unwrap()
    }

    fn attach(&self, from: &str) -> MsgId {
        self.open(
            from,
            "attach",
            g::AttachRequest {
                name: "tui".into(),
                client_version: "0.6.0".into(),
            },
        )
    }

    fn subscribe(&self, from: &str, pattern: &str, marks: Vec<g::Mark>, resume: bool) -> MsgId {
        let rules = self.rep.rules();
        self.open(
            from,
            "tree",
            g::TreeRequest {
                pattern: pattern.into(),
                rules,
                marks,
                resume,
            },
        )
    }

    /// Stream items: `stream_chunk`s whose `common.Reply.ok` is a ServerEvent.
    fn events(&self, to: &str, cause: MsgId) -> Vec<g::ServerEvent> {
        self.link
            .got
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.kind == Kind::StreamChunk && e.to == a(to) && e.cause == Some(cause))
            .filter_map(
                |e| match c::Reply::decode(e.payload.clone()).unwrap().result {
                    Some(c::reply::Result::Ok(b)) => {
                        Some(g::ServerEvent::decode(b.as_slice()).unwrap())
                    }
                    _ => None,
                },
            )
            .collect()
    }

    fn reply(&self, cause: MsgId) -> Option<c::Reply> {
        self.link
            .got
            .lock()
            .unwrap()
            .iter()
            .find(|e| e.kind == Kind::Reply && e.cause == Some(cause))
            .map(|e| c::Reply::decode(e.payload.clone()).unwrap())
    }

    fn chunk(
        &self,
        from: &str,
        attach: MsgId,
        remote: &str,
        body: Vec<u8>,
    ) -> Result<MsgId, GatewayError> {
        let ev = c::Event {
            name: Some(c::event::Name::Remote(remote.into())),
            body,
        };
        self.send(from, Kind::StreamChunk, encode(&ev), Some(attach))
    }

    async fn append(&self, kind: &str, payload: impl Into<Bytes>) {
        let t = a(T1);
        let m = self.src.append(&t, kind, payload, self.now());
        self.rep.appended(&t);
        until("the replicator", || {
            (self.rep.read().position(&t).map(|p| p.seq) >= Some(m.seq)).then_some(())
        })
        .await;
    }

    fn call(&self, from: &str, name: &str, args: Vec<u8>) -> Result<MsgId, GatewayError> {
        let body = c::Call {
            target: Some(c::call::Target::Remote(name.into())),
            args,
        };
        self.send(from, Kind::Call, encode(&body), None)
    }
}

fn ok_bytes(r: c::Reply) -> Vec<u8> {
    match r.result {
        Some(c::reply::Result::Ok(b)) => b,
        other => panic!("not ok: {other:?}"),
    }
}

fn err_of(r: c::Reply) -> c::ServiceError {
    match r.result {
        Some(c::reply::Result::Error(e)) => e,
        other => panic!("not an error: {other:?}"),
    }
}

fn tree_batches(evs: &[g::ServerEvent]) -> Vec<g::TreeBatch> {
    evs.iter().filter_map(|e| e.tree.clone()).collect()
}

fn prop_n(ty: &str, prop: &str) -> u32 {
    node_types()
        .unwrap()
        .for_name(ty)
        .unwrap()
        .prop(prop)
        .unwrap()
        .n
}

fn token_values(batches: &[g::TreeBatch]) -> Vec<u64> {
    batches
        .iter()
        .flat_map(|b| b.deltas.iter())
        .filter_map(|d| d.set.as_ref())
        .filter(|s| s.prop == prop_n("Thread", "tokens"))
        .filter_map(|s| s.value.as_ref().and_then(|v| v.uint))
        .collect()
}

#[tokio::test(start_paused = true)]
async fn attach_answers_with_a_grant_and_shows_presence() {
    let h = harness(Tools::All, |_| {});
    let id = h.attach(CLIENT);
    let info = until("attach info", || {
        h.events(CLIENT, id).into_iter().find_map(|e| e.attach)
    })
    .await;
    assert_eq!(info.client, CLIENT);
    assert_eq!(info.rules, h.rep.rules());
    assert!(!info.grant.is_empty());
    assert!(info.grant_expires_ms > h.now());
    assert!(
        info.limits
            .iter()
            .any(|l| l.remote == "gateway.answer_prompt" && l.count == 20),
        "limits reach the client (spec 10.1)"
    );
    let all: Vec<String> = registry::CAPABILITIES
        .iter()
        .map(|c| (*c).to_owned())
        .collect();
    assert_eq!(info.features, all, "every service by default");
    assert_eq!(info.server_commit, None, "unset shows as unknown");
    assert_eq!(info.server_channel, None);
    assert_eq!(
        h.rep.read().get(&a(CLIENT), "name"),
        Some(&Value::from("tui"))
    );
    assert_eq!(h.gw.sessions(), 1);
}

/// `h7 debug` reads what each open stream is from the gateway, so a chunk
/// it sees mid-stream still names its subscription (contract spec 8.5).
#[tokio::test(start_paused = true)]
async fn each_open_stream_is_named_until_it_closes() {
    let h = harness(Tools::All, |_| {});
    let attach = h.attach(CLIENT);
    let sub = h.subscribe(CLIENT, "thread/**", vec![], false);
    let book = h.gw.streams();
    let tree = until("the tree stream", || book.get(&a(CLIENT), sub)).await;
    assert_eq!(tree.kind, "tree");
    assert!(tree.target.ends_with("/thread/**"), "{}", tree.target);
    let attached = book.get(&a(CLIENT), attach).unwrap();
    assert_eq!((attached.kind, attached.target.as_str()), ("attach", "tui"));
    assert_eq!(book.client_version(&a(CLIENT)).as_deref(), Some("0.6.0"));
    h.gw.client_gone(&a(CLIENT));
    until("the session to end", || {
        book.get(&a(CLIENT), sub).is_none().then_some(())
    })
    .await;
    assert_eq!(book.client_version(&a(CLIENT)), None);
}

#[tokio::test(start_paused = true)]
async fn attach_carries_the_nodes_features_commit_and_channel() {
    let h = harness(Tools::All, |c| {
        c.features = vec!["thread.v1".into(), "intents.v1".into()];
        c.server_commit = Some("1a2b3c4".into());
        c.server_channel = Some("nightly".into());
    });
    let id = h.attach(CLIENT);
    let info = until("attach info", || {
        h.events(CLIENT, id).into_iter().find_map(|e| e.attach)
    })
    .await;
    assert_eq!(info.features, ["thread.v1", "intents.v1"]);
    assert_eq!(info.server_commit.as_deref(), Some("1a2b3c4"));
    assert_eq!(info.server_channel.as_deref(), Some("nightly"));
}

#[tokio::test(start_paused = true)]
async fn a_tree_subscription_streams_the_subtree_then_live_deltas() {
    let h = harness(Tools::All, |_| {});
    h.append("status", "running").await;
    h.attach(CLIENT);
    let sub = h.subscribe(CLIENT, "thread/**", vec![], false);
    let first = until("the first batch", || {
        tree_batches(&h.events(CLIENT, sub))
            .into_iter()
            .find(|b| b.live)
    })
    .await;
    assert!(first.full || tree_batches(&h.events(CLIENT, sub))[0].full);
    let status = first
        .deltas
        .iter()
        .filter_map(|d| d.set.as_ref())
        .find(|s| s.prop == prop_n("Thread", "status"))
        .unwrap();
    assert_eq!(
        status.value.as_ref().unwrap().text.as_deref(),
        Some("running")
    );
    assert_eq!(first.marks[0].thread, T1);
    h.append("usage", 5i64.to_le_bytes().to_vec()).await;
    until("a live token delta", || {
        token_values(&tree_batches(&h.events(CLIENT, sub)))
            .contains(&5)
            .then_some(())
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_slow_client_gets_the_latest_value() {
    let h = harness(Tools::All, |_| {});
    h.attach(CLIENT);
    let sub = h.subscribe(CLIENT, "thread/**", vec![], false);
    until("live", || {
        tree_batches(&h.events(CLIENT, sub))
            .into_iter()
            .find(|b| b.live)
    })
    .await;
    h.link.busy.store(true, Ordering::SeqCst);
    for _ in 0..50 {
        h.append("usage", 1i64.to_le_bytes().to_vec()).await;
    }
    h.link.busy.store(false, Ordering::SeqCst);
    until("the latest tokens", || {
        token_values(&tree_batches(&h.events(CLIENT, sub)))
            .contains(&50)
            .then_some(())
    })
    .await;
    let seen = token_values(&tree_batches(&h.events(CLIENT, sub)));
    assert!(seen.len() <= 3, "coalesced, got {seen:?}");
    assert_eq!(seen.last(), Some(&50));
}

#[tokio::test(start_paused = true)]
async fn a_reconnect_resumes_from_marks() {
    let h = harness(Tools::All, |_| {});
    h.append("status", "running").await;
    h.attach(CLIENT);
    let sub = h.subscribe(CLIENT, "thread/**", vec![], false);
    let live = until("live", || {
        tree_batches(&h.events(CLIENT, sub))
            .into_iter()
            .find(|b| b.live)
    })
    .await;
    h.gw.client_gone(&a(CLIENT));
    until("the session to end", || {
        (h.gw.sessions() == 0).then_some(())
    })
    .await;
    h.append("status", "idle").await;
    h.attach(CLIENT);
    let again = h.subscribe(CLIENT, "thread/**", live.marks.clone(), true);
    let b = until("the resume batch", || {
        tree_batches(&h.events(CLIENT, again))
            .into_iter()
            .find(|b| b.live)
    })
    .await;
    assert!(!b.full && b.reset_ephemeral && b.resets.is_empty());
    let props: Vec<(u32, Option<&str>)> = b
        .deltas
        .iter()
        .filter_map(|d| d.set.as_ref())
        .map(|s| (s.prop, s.value.as_ref().and_then(|v| v.text.as_deref())))
        .collect();
    assert_eq!(props, vec![(prop_n("Thread", "status"), Some("idle"))]);
}

#[tokio::test(start_paused = true)]
async fn a_log_stream_pages_every_entry() {
    let h = harness(Tools::All, |_| {});
    for i in 0..3 {
        h.append("status", format!("s{i}")).await;
    }
    h.attach(CLIENT);
    let sub = h.open(
        CLIENT,
        "log",
        g::LogRequest {
            thread: T1.into(),
            from: None,
        },
    );
    let batch = until("a log batch", || {
        h.events(CLIENT, sub).into_iter().find_map(|e| e.log)
    })
    .await;
    assert_eq!(batch.entries.len(), 3);
    assert_eq!(batch.head.unwrap().seq, 3);
    assert!(batch.live);
    assert_eq!(
        LogEntry::decode(&batch.entries[2]).unwrap().payload,
        Bytes::from("s2")
    );
}

fn prompt_open(id: &str, timeout_ms: Option<u64>) -> Vec<u8> {
    pb::tree::PromptOpenEvent {
        id: id.into(),
        question: "Allow?".into(),
        choices: vec!["yes".into()],
        timeout_ms,
    }
    .encode_to_vec()
}

fn answer(prompt: &str, text: &str) -> Vec<u8> {
    g::AnswerPromptRemote {
        prompt: prompt.into(),
        answer: text.into(),
    }
    .encode_to_vec()
}

fn prompt_replies(h: &H) -> Vec<pb::prompt::ReplyRequest> {
    h.server
        .got
        .lock()
        .unwrap()
        .iter()
        .filter(|e| e.kind == Kind::Call && e.to == a(T1))
        .map(|e| {
            let call = c::Call::decode(e.payload.clone()).unwrap();
            assert_eq!(call.target, Some(c::call::Target::Method("reply".into())));
            pb::prompt::ReplyRequest::decode(call.args.as_slice()).unwrap()
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn the_first_answer_wins_and_the_owner_hears_it() {
    let h = harness(Tools::All, |_| {});
    h.append("tree.prompt_open", prompt_open("p1", None)).await;
    until("the desk", || (h.gw.open_prompts() == 1).then_some(())).await;
    let p1 = format!("{T1}/prompt/p1");
    let first = h.call(CLIENT, "answer_prompt", answer(&p1, "yes")).unwrap();
    let won = until("the winner's reply", || h.reply(first)).await;
    assert!(
        g::AnswerPromptRemoteReply::decode(ok_bytes(won).as_slice())
            .unwrap()
            .won
    );
    let second = h.call(OTHER, "answer_prompt", answer(&p1, "no")).unwrap();
    let lost = until("the loser's reply", || h.reply(second)).await;
    assert_eq!(err_of(lost).code, "h7/prompt_answered");
    let r = until("the owner's prompt.reply call", || prompt_replies(&h).pop()).await;
    assert_eq!(
        (
            r.prompt.as_str(),
            r.answer.as_deref(),
            r.by.as_deref(),
            r.timed_out
        ),
        (p1.as_str(), Some("yes"), Some(CLIENT), false)
    );
}

const GIT: &str = "h7://you/laptop/plugin/git";

/// Opens a plugin's ask as the plugin host does: a live Prompt node under
/// the plugin, with these props before its deadline and status.
async fn plugin_prompt(h: &H, id: &str, props: Vec<(&str, Value)>) -> String {
    let at = a(&format!("{GIT}/prompt/{id}"));
    let deadline = Value::Time(h.now() + 60_000);
    for (prop, value) in props
        .into_iter()
        .chain([("deadline_ms", deadline), ("status", Value::from("open"))])
    {
        h.rep.set_ephemeral(&at, prop, value).unwrap();
    }
    until("the desk", || (h.gw.open_prompts() == 1).then_some(())).await;
    at.to_string()
}

/// The answers the desk sent the plugin.
fn plugin_answers(h: &H) -> Vec<Option<String>> {
    h.server
        .got
        .lock()
        .unwrap()
        .iter()
        .filter(|e| e.kind == Kind::Call && e.to == a(GIT))
        .map(|e| {
            let call = c::Call::decode(e.payload.clone()).unwrap();
            pb::prompt::ReplyRequest::decode(call.args.as_slice())
                .unwrap()
                .answer
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn an_answer_off_the_pattern_is_refused_and_the_prompt_stays_open() {
    let h = harness(Tools::All, |_| {});
    let p = plugin_prompt(
        &h,
        "ask-1",
        vec![
            ("question", Value::from("Branch?")),
            ("form", Value::I64(pb::intents::AskForm::Text as i64)),
            ("pattern", Value::from("[a-z][a-z0-9-]*")),
        ],
    )
    .await;
    let off = h
        .call(CLIENT, "answer_prompt", answer(&p, "Main branch"))
        .unwrap();
    let refused = err_of(until("the refusal", || h.reply(off)).await);
    assert_eq!(refused.code, "h7/gateway_bad_request");
    assert!(refused.message.contains("pattern"), "{refused:?}");
    assert_eq!(h.gw.open_prompts(), 1, "still open");
    let on = h
        .call(CLIENT, "answer_prompt", answer(&p, "fix-42"))
        .unwrap();
    let won = until("the winner's reply", || h.reply(on)).await;
    assert!(
        g::AnswerPromptRemoteReply::decode(ok_bytes(won).as_slice())
            .unwrap()
            .won
    );
    let sent = until("the plugin's answer", || plugin_answers(&h).pop()).await;
    assert_eq!(sent.as_deref(), Some("fix-42"));
}

#[tokio::test(start_paused = true)]
async fn a_multi_answer_is_a_json_list_of_the_choices() {
    let h = harness(Tools::All, |_| {});
    let p = plugin_prompt(
        &h,
        "ask-2",
        vec![
            ("question", Value::from("Which ones?")),
            ("form", Value::I64(pb::intents::AskForm::Multi as i64)),
            ("choices", Value::List(vec!["a".into(), "b".into()])),
        ],
    )
    .await;
    for bad in ["a", r#"["a","c"]"#, r#"[1]"#] {
        let id = h.call(CLIENT, "answer_prompt", answer(&p, bad)).unwrap();
        let refused = err_of(until("the refusal", || h.reply(id)).await);
        assert_eq!(refused.code, "h7/gateway_bad_request", "{bad}");
    }
    let ok = h
        .call(CLIENT, "answer_prompt", answer(&p, r#"["b","a"]"#))
        .unwrap();
    until("the winner's reply", || h.reply(ok)).await;
    let sent = until("the plugin's answer", || plugin_answers(&h).pop()).await;
    assert_eq!(sent.as_deref(), Some(r#"["b","a"]"#));
    // Once answered, a late answer hears so, even a badly shaped one.
    let late = h.call(CLIENT, "answer_prompt", answer(&p, "a")).unwrap();
    let refused = err_of(until("the late refusal", || h.reply(late)).await);
    assert_eq!(refused.code, "h7/prompt_answered");
}

#[tokio::test(start_paused = true)]
async fn an_unanswered_prompt_times_out() {
    let h = harness(Tools::All, |_| {});
    h.append("tree.prompt_open", prompt_open("p2", Some(200)))
        .await;
    until("the desk", || (h.gw.open_prompts() == 1).then_some(())).await;
    h.clock.fetch_add(1000, Ordering::SeqCst);
    let r = until("the timeout", || prompt_replies(&h).pop()).await;
    assert!(r.timed_out && r.answer.is_none());
    let late = h
        .call(
            CLIENT,
            "answer_prompt",
            answer(&format!("{T1}/prompt/p2"), "yes"),
        )
        .unwrap();
    assert_eq!(
        err_of(until("the late reply", || h.reply(late)).await).code,
        "h7/prompt_expired"
    );
}

#[tokio::test(start_paused = true)]
async fn a_decision_survives_a_down_server_link() {
    let h = harness(Tools::All, |_| {});
    h.server.down.store(true, Ordering::SeqCst);
    h.append("tree.prompt_open", prompt_open("p3", None)).await;
    until("the desk", || (h.gw.open_prompts() == 1).then_some(())).await;
    h.call(
        CLIENT,
        "answer_prompt",
        answer(&format!("{T1}/prompt/p3"), "yes"),
    )
    .unwrap();
    until("the refused notice", || {
        h.gw.stats()
            .last_failure
            .filter(|f| f.contains("h7/gateway_refused"))
    })
    .await;
    assert!(prompt_replies(&h).is_empty());
    h.server.down.store(false, Ordering::SeqCst);
    let r = until("the retried reply", || prompt_replies(&h).pop()).await;
    assert_eq!(r.answer.as_deref(), Some("yes"));
}

#[tokio::test(start_paused = true)]
async fn remote_calls_over_the_rate_are_told_to_wait() {
    let h = harness(Tools::All, |_| {});
    let ids: Vec<MsgId> = (0..25)
        .map(|_| {
            h.call(
                CLIENT,
                "answer_prompt",
                answer(&format!("{T1}/prompt/none"), "x"),
            )
            .unwrap()
        })
        .collect();
    let replies = until("every reply", || {
        ids.iter()
            .map(|id| h.reply(*id))
            .collect::<Option<Vec<_>>>()
    })
    .await;
    let busy: Vec<c::ServiceError> = replies
        .into_iter()
        .filter(|r| matches!(r.result, Some(c::reply::Result::Error(_))))
        .map(err_of)
        .filter(|e| e.code == "h7/busy")
        .collect();
    assert!(!busy.is_empty());
    assert!(
        busy.iter()
            .all(|e| busy_of(&e.code, &e.details).is_some_and(|d| d > Duration::ZERO))
    );
}

#[tokio::test(start_paused = true)]
async fn presence_over_the_rate_coalesces_to_the_latest() {
    let h = harness(Tools::All, |_| {});
    let attach = h.attach(CLIENT);
    until("attach", || {
        h.events(CLIENT, attach).into_iter().find_map(|e| e.attach)
    })
    .await;
    for i in 0..30 {
        let args = g::PresenceRemote {
            focus: None,
            typing: i == 29,
            name: None,
        }
        .encode_to_vec();
        h.chunk(CLIENT, attach, "gateway.presence", args).unwrap();
    }
    // 10 fit the rate at once (typing false); the rest coalesce to the latest (typing true).
    until("the last presence", || {
        (h.rep.read().get(&a(CLIENT), "typing") == Some(&Value::Bool(true))).then_some(())
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_remote_needs_its_tool_in_the_grant() {
    let h = harness(Tools::only(["something:else"]), |_| {});
    let err = h
        .call(
            CLIENT,
            "answer_prompt",
            answer(&format!("{T1}/prompt/p"), "x"),
        )
        .unwrap_err();
    assert!(matches!(err, GatewayError::Refused { .. }), "{err:?}");
}

#[tokio::test(start_paused = true)]
async fn a_remote_event_chunk_needs_its_tool_too() {
    // The Warden does not classify chunks (decision 10): the session's check is the only one.
    let h = harness(Tools::only(["gateway:attach", "gateway:read"]), |_| {});
    let attach = h.attach(CLIENT);
    until("attach", || {
        h.events(CLIENT, attach).into_iter().find_map(|e| e.attach)
    })
    .await;
    let args = g::PresenceRemote {
        focus: None,
        typing: true,
        name: None,
    }
    .encode_to_vec();
    h.chunk(CLIENT, attach, "gateway.presence", args).unwrap();
    let f = until("the refusal", || {
        h.events(CLIENT, attach).into_iter().find_map(|e| e.failure)
    })
    .await;
    assert_eq!(f.code, "h7/gateway_not_granted");
    // The attach stream's refusal carries the envelope too.
    let p = f.problem.expect("a failure carries problem");
    assert_eq!(
        (p.code.as_str(), p.from.as_str()),
        ("h7/gateway_not_granted", "server")
    );
    assert_ne!(
        h.rep.read().get(&a(CLIENT), "typing"),
        Some(&Value::Bool(true))
    );
}

#[tokio::test(start_paused = true)]
async fn a_grant_is_renewed_before_it_expires() {
    let h = harness(Tools::All, |_| {});
    h.attach(CLIENT);
    let body = c::Call {
        target: Some(c::call::Target::Method("grant".into())),
        args: vec![],
    };
    let id = h.send(CLIENT, Kind::Call, encode(&body), None).unwrap();
    let fresh =
        g::GrantReply::decode(ok_bytes(until("the grant", || h.reply(id)).await).as_slice())
            .unwrap();
    assert!(!fresh.grant.is_empty() && fresh.expires_ms > h.now());
}

#[tokio::test(start_paused = true)]
async fn a_full_mailbox_answers_busy() {
    let h = harness(Tools::All, |c| {
        c.mailbox = 1;
        c.control_queue = 1;
    });
    h.link.busy.store(true, Ordering::SeqCst);
    let attach = h.attach(CLIENT);
    let mut busy = None;
    for _ in 0..50 {
        match h.chunk(CLIENT, attach, "gateway.presence", vec![]) {
            Ok(_) => tokio::time::sleep(Duration::from_millis(2)).await,
            Err(e) => {
                busy = Some(e);
                break;
            }
        }
    }
    let err = busy.expect("the mailbox must fill while the link is stalled");
    assert_eq!(err.code(), "h7/busy");
    assert_eq!(err.retry_after(), Some(Duration::from_millis(10)));
}

#[tokio::test(start_paused = true)]
async fn client_gone_ends_the_session_and_its_presence() {
    let h = harness(Tools::All, |_| {});
    h.attach(CLIENT);
    until("presence", || h.rep.read().exists(&a(CLIENT)).then_some(())).await;
    h.gw.client_gone(&a(CLIENT));
    until("no presence", || {
        (!h.rep.read().exists(&a(CLIENT)) && h.gw.sessions() == 0).then_some(())
    })
    .await;
    assert_eq!(h.gw.stats().failed, 0);
    assert_eq!(h.gw.stats().ended, 1);
}

#[tokio::test(start_paused = true)]
async fn a_quick_reconnect_keeps_the_new_presence() {
    let h = harness(Tools::All, |_| {});
    h.attach(CLIENT);
    until("presence", || h.rep.read().exists(&a(CLIENT)).then_some(())).await;
    h.gw.client_gone(&a(CLIENT));
    let again = h.attach(CLIENT);
    until("the new attach", || {
        h.events(CLIENT, again).into_iter().find_map(|e| e.attach)
    })
    .await;
    until("the old session to end", || {
        (h.gw.stats().ended == 1).then_some(())
    })
    .await;
    assert!(
        h.rep.read().exists(&a(CLIENT)),
        "the old supervisor left the new presence alone"
    );
    assert_eq!(h.gw.sessions(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_crashed_session_is_counted_and_cleaned_up() {
    let h = harness(Tools::All, |_| {});
    h.attach(CLIENT);
    until("presence", || h.rep.read().exists(&a(CLIENT)).then_some(())).await;
    h.gw.crash_session(&a(CLIENT)).unwrap();
    until("cleanup", || {
        (!h.rep.read().exists(&a(CLIENT)) && h.gw.sessions() == 0).then_some(())
    })
    .await;
    let s = h.gw.stats();
    assert_eq!(s.failed, 1);
    assert!(
        s.last_failure
            .unwrap()
            .starts_with("h7/gateway_session_failed")
    );
}

#[tokio::test(start_paused = true)]
async fn service_replies_reach_the_client_through_its_session() {
    let h = harness(Tools::All, |_| {});
    h.attach(CLIENT);
    let files = a("h7://you/laptop/svc/files");
    let call = h
        .grants
        .stamp(
            Envelope::new(Kind::Call, a(CLIENT), files.clone(), Bytes::new()),
            h.now(),
        )
        .unwrap();
    let id = call.id;
    h.w.warden
        .check_envelope(call, Origin::Local, &h.classify, h.now())
        .unwrap();
    // What Plan 1B's router does: its Warden gate admits the reply, then it routes it to the client.
    let reply = Envelope::new(
        Kind::Reply,
        files,
        a(CLIENT),
        Bytes::from_static(b"listing"),
    )
    .caused_by(id);
    let admitted =
        h.w.warden
            .check_envelope(reply, Origin::Local, &NoClassify, h.now())
            .unwrap();
    h.gw.to_client(admitted.into_parts().0).unwrap();
    until("the reply", || {
        h.link
            .got
            .lock()
            .unwrap()
            .iter()
            .any(|e| e.cause == Some(id) && e.payload == Bytes::from_static(b"listing"))
            .then_some(())
    })
    .await;
}

/// Stamps a window's `commands.run` that carries a forged caller and
/// returns the caller the gateway left in it.
fn stamped_run(h: &H, from: &str) -> Option<pb::intents::Caller> {
    let run = pb::commands::RunRequest {
        line: "/help".into(),
        thread: Some(T1.into()),
        caller: Some(pb::intents::Caller {
            kind: pb::intents::CallerKind::Window as i32,
            client: Some(OTHER.into()),
            thread: None,
            token: "guessed".into(),
        }),
        ..Default::default()
    };
    let call = c::Call {
        target: Some(c::call::Target::Method("run".into())),
        args: run.encode_to_vec(),
    };
    let env = Envelope::new(
        Kind::Call,
        a(from),
        a("h7://you/laptop/svc/commands"),
        encode(&call),
    );
    let out = h.gw.stamp_caller(env);
    let call = c::Call::decode(out.payload).unwrap();
    pb::commands::RunRequest::decode(call.args.as_slice())
        .unwrap()
        .caller
}

#[tokio::test(start_paused = true)]
async fn a_window_call_gets_a_caller_of_its_live_session() {
    let h = harness(Tools::All, |_| {});
    assert_eq!(stamped_run(&h, CLIENT), None, "no session, no caller");
    h.attach(CLIENT);
    until("presence", || h.rep.read().exists(&a(CLIENT)).then_some(())).await;
    let caller = stamped_run(&h, CLIENT).unwrap();
    assert_eq!(caller.client.as_deref(), Some(CLIENT));
    assert_eq!(caller.thread.as_deref(), Some(T1));
    let owner = h.gw.resolve_caller(&caller.token).unwrap();
    assert_eq!(owner.client, a(CLIENT));
    assert_eq!(h.gw.caller_tokens(&a(CLIENT)), 1);
    assert_eq!(h.gw.resolve_caller("guessed"), None);
}

#[tokio::test(start_paused = true)]
async fn caller_tokens_die_with_the_session() {
    let h = harness(Tools::All, |_| {});
    h.attach(CLIENT);
    until("presence", || h.rep.read().exists(&a(CLIENT)).then_some(())).await;
    let old = stamped_run(&h, CLIENT).unwrap().token;
    h.gw.client_gone(&a(CLIENT));
    assert_eq!(stamped_run(&h, CLIENT), None, "a gone session mints none");
    // A quick reconnect is a new session: the old tokens still die.
    h.attach(CLIENT);
    until("the old session to end", || {
        (h.gw.stats().ended == 1).then_some(())
    })
    .await;
    assert_eq!(h.gw.resolve_caller(&old), None);
    let new = stamped_run(&h, CLIENT).unwrap().token;
    let owner = h.gw.resolve_caller(&new).unwrap();
    assert_eq!(owner.client, a(CLIENT));
    assert_eq!(h.gw.caller_tokens(&a(CLIENT)), 1);
}
