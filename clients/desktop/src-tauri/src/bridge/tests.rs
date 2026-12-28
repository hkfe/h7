#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use h7_protocol::transport;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};
use tokio::time::timeout;

use super::*;
use crate::dialogs::fake::{Shown, fake};
use crate::dialogs::{FORGOTTEN, GUARD, Noes, PAUSE};

const WAIT: Duration = Duration::from_secs(10);

/// A page that keeps what it is sent, and says it caught up when told to.
struct TestPage {
    got: mpsc::UnboundedSender<Value>,
    behind: mpsc::UnboundedSender<oneshot::Sender<()>>,
}

struct Seen {
    got: mpsc::UnboundedReceiver<Value>,
    behind: mpsc::UnboundedReceiver<oneshot::Sender<()>>,
}

fn page() -> (TestPage, Seen) {
    let (got, got_too) = mpsc::unbounded_channel();
    let (behind, behind_too) = mpsc::unbounded_channel();
    let seen = Seen {
        got: got_too,
        behind: behind_too,
    };
    (TestPage { got, behind }, seen)
}

impl Page for TestPage {
    fn send(&self, json: String) -> bool {
        self.got.send(serde_json::from_str(&json).unwrap()).is_ok()
    }

    fn caught_up(&self) -> oneshot::Receiver<()> {
        let (tell, told) = oneshot::channel();
        let _ = self.behind.send(tell);
        told
    }

    // The tests answer through `Seen::behind`.
    fn has_caught_up(&self) {}
}

impl Seen {
    /// What comes next; None once the link has let the page go.
    async fn next(&mut self) -> Option<Value> {
        timeout(WAIT, self.got.recv()).await.unwrap()
    }
}

/// The server's end of a link.
struct Far {
    read: BufReader<ReadHalf<DuplexStream>>,
    write: WriteHalf<DuplexStream>,
}

impl Far {
    /// The next line; None once the link has closed.
    async fn line(&mut self) -> Option<Value> {
        let mut line = String::new();
        let read = timeout(WAIT, self.read.read_line(&mut line)).await.unwrap();
        (read.unwrap() > 0).then(|| serde_json::from_str(&line).unwrap())
    }

    async fn say(&mut self, message: Value) {
        let line = format!("{message}\n");
        timeout(WAIT, self.write.write_all(line.as_bytes()))
            .await
            .unwrap()
            .unwrap();
    }
}

fn pair(size: usize) -> (Client, Far) {
    let (near, far) = tokio::io::duplex(size);
    let (read, write) = tokio::io::split(far);
    let far = Far {
        read: BufReader::new(read),
        write,
    };
    (Client::over(Box::new(near)), far)
}

fn link(size: usize) -> (Arc<Links>, u32, Far, Seen) {
    let links = Arc::new(Links::new(Arc::new(fake().0)));
    let (client, far) = pair(size);
    let (page, seen) = page();
    let id = links.add(links.page_load(), client, page).unwrap();
    (links, id, far, seen)
}

fn ask(id: u64) -> String {
    format!("{{\"id\":{id},\"type\":\"sessions.list\"}}\n")
}

#[tokio::test]
async fn requests_and_messages_pass_in_order() {
    let (links, id, mut far, mut seen) = link(1 << 16);
    for n in 2..20 {
        links.send(id, &ask(n), Reach::Page);
    }
    for n in 2..20 {
        assert_eq!(far.line().await.unwrap()["id"], n);
        far.say(json!({"type":"ok","id":n,"result":{}})).await;
    }
    for n in 2..20 {
        let got = seen.next().await.unwrap();
        assert_eq!(got["type"], "message");
        assert_eq!(got["message"]["id"], n);
    }
}

#[tokio::test]
async fn a_type_not_allowed_is_refused_and_never_written() {
    let (links, id, mut far, mut seen) = link(1 << 16);
    links.send(id, "{\"id\":7,\"type\":\"server.stop\"}\n", Reach::Page);
    let refused = seen.next().await.unwrap();
    assert_eq!(refused["message"]["type"], "error");
    assert_eq!(refused["message"]["id"], 7);
    assert_eq!(refused["message"]["code"], "forbidden");
    links.send(id, &ask(8), Reach::Page);
    assert_eq!(far.line().await.unwrap()["id"], 8);
}

#[tokio::test]
async fn a_server_that_closes_ends_the_link_once_and_last() {
    let (links, id, mut far, mut seen) = link(1 << 16);
    far.say(json!({"type":"server_stopping"})).await;
    drop(far);
    let last = seen.next().await.unwrap();
    assert_eq!(last["message"]["type"], "server_stopping");
    assert_eq!(seen.next().await.unwrap(), json!({"type":"closed"}));
    links.send(id, "{\"id\":7,\"type\":\"server.stop\"}", Reach::Page);
    assert_eq!(seen.next().await, None);
}

// The page writes as the server goes: what it said last must still arrive,
// or the page takes a stop on purpose for a crash and starts a new server.
#[tokio::test]
async fn a_write_that_fails_still_reads_what_the_server_said_last() {
    for _ in 0..50 {
        let (links, id, mut far, mut seen) = link(1 << 16);
        far.say(json!({"type":"server_stopping"})).await;
        links.send(id, &ask(2), Reach::Page);
        drop(far);
        let last = seen.next().await.unwrap();
        assert_eq!(last["message"]["type"], "server_stopping");
        assert_eq!(seen.next().await.unwrap(), json!({"type":"closed"}));
    }
}

#[tokio::test]
async fn a_line_that_is_no_message_ends_the_link_with_an_error() {
    let (_links, _id, mut far, mut seen) = link(1 << 16);
    far.write.write_all(b"not json\n").await.unwrap();
    let closed = seen.next().await.unwrap();
    assert_eq!(closed["type"], "closed");
    assert!(closed["error"].as_str().unwrap().contains("a line of"));
}

#[tokio::test]
async fn closing_writes_what_was_sent_then_ends_quietly() {
    let (links, id, mut far, mut seen) = link(1 << 16);
    links.send(id, &ask(2), Reach::Page);
    links.close(id);
    assert_eq!(far.line().await.unwrap()["id"], 2);
    assert_eq!(far.line().await, None);
    assert_eq!(seen.next().await, None);
}

#[tokio::test]
async fn a_page_that_loads_again_ends_its_links_and_those_on_their_way() {
    let (links, _id, mut far, mut seen) = link(1 << 16);
    let before = links.page_load();
    links.close_all();
    assert_eq!(far.line().await, None);
    assert_eq!(seen.next().await, None);
    let (client, _far) = pair(64);
    assert_eq!(links.add(before, client, page().0), None);
}

#[tokio::test]
async fn a_page_that_is_behind_stops_the_reading_until_it_caught_up() {
    let (links, id, mut far, mut seen) = link(1 << 10);
    let feed = tokio::spawn(async move {
        for n in 0..2 * UNREAD_MESSAGES {
            let line = json!({"type":"event","seq":n});
            far.write
                .write_all(format!("{line}\n").as_bytes())
                .await
                .unwrap();
        }
        far
    });
    let tell = timeout(WAIT, seen.behind.recv()).await.unwrap().unwrap();
    // It reads no more, but still writes.
    links.send(id, &ask(2), Reach::Page);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(seen.got.len(), UNREAD_MESSAGES);
    assert!(!feed.is_finished());

    tell.send(()).unwrap();
    let mut far = timeout(WAIT, feed).await.unwrap().unwrap();
    assert_eq!(far.line().await.unwrap()["id"], 2);
    for n in 0..2 * UNREAD_MESSAGES {
        assert_eq!(seen.next().await.unwrap()["message"]["seq"], n);
    }
}

#[tokio::test]
async fn a_server_that_takes_nothing_fills_the_queue_and_no_more() {
    let (links, id, mut far, mut seen) = link(1);
    let sent = QUEUE as u64 + 10;
    for n in 0..sent {
        links.send(id, &ask(n), Reach::Page);
    }
    let refused = seen.next().await.unwrap();
    assert_eq!(refused["message"]["code"], "overloaded");
    assert_eq!(refused["message"]["retry"], true);
    // Once there is room it may be sent again, with its id.
    let again = refused["message"]["id"].as_u64().unwrap();
    for n in 0..again {
        assert_eq!(far.line().await.unwrap()["id"], n);
    }
    for n in again + 1..sent {
        let refused = seen.next().await.unwrap();
        assert_eq!(refused["message"]["id"], n);
    }
    links.send(id, &ask(again), Reach::Page);
    assert_eq!(far.line().await.unwrap()["id"], again);
}

/// A link with thread `s` open, whose dialogs the test answers.
async fn asking() -> (Arc<Links>, u32, Far, Seen, mpsc::UnboundedReceiver<Shown>) {
    let (dialogs, shown) = fake();
    let links = Arc::new(Links::new(Arc::new(dialogs)));
    let (id, far, seen) = opened(&links).await;
    (links, id, far, seen, shown)
}

/// One more link of `links`, with thread `s` open.
async fn opened(links: &Arc<Links>) -> (u32, Far, Seen) {
    links.picked().add("/a".into());
    let (client, mut far) = pair(1 << 16);
    let (page, mut seen) = page();
    let id = links.add(links.page_load(), client, page).unwrap();
    let open = json!({"id":100,"type":"session.open","cwd":"/a"});
    links.send(id, &open.to_string(), Reach::Page);
    assert_eq!(far.line().await.unwrap()["id"], 100);
    far.say(json!({"type":"ok","id":100,"result":{
        "session":{"session_id":"s","cwd":"/a","chat_id":"c"},"transcript":[],"seq":0}}))
        .await;
    assert_eq!(seen.next().await.unwrap()["message"]["id"], 100);
    (id, far, seen)
}

fn auto(id: u64) -> String {
    json!({"id":id,"type":"session.set_mode","session_id":"s","mode":"auto"}).to_string()
}

/// A yes from someone who has read it.
const YES: Answer = Answer::Yes(GUARD);

async fn asked(shown: &mut mpsc::UnboundedReceiver<Shown>) -> oneshot::Sender<Answer> {
    match timeout(WAIT, shown.recv()).await.unwrap().unwrap() {
        Shown::Confirm(_, answer) => answer,
        other => panic!("{other:?}"),
    }
}

async fn refused(seen: &mut Seen) -> (u64, String, String) {
    let message = seen.next().await.unwrap()["message"].take();
    assert_eq!(message["type"], "error", "{message}");
    let text = |key: &str| message[key].as_str().unwrap().to_owned();
    (
        message["id"].as_u64().unwrap(),
        text("code"),
        text("message"),
    )
}

#[tokio::test]
async fn a_request_held_for_a_yes_lets_others_by_and_goes_after_it() {
    let (links, id, mut far, _seen, mut shown) = asking().await;
    links.send(id, &ask(2), Reach::Page);
    links.send(id, &auto(3), Reach::Page);
    links.send(id, &ask(4), Reach::Page);
    links.send(id, &ask(5), Reach::Page);
    let yes = asked(&mut shown).await;
    for n in [2, 4, 5] {
        assert_eq!(far.line().await.unwrap()["id"], n);
    }
    yes.send(YES).unwrap();
    let sent = far.line().await.unwrap();
    assert_eq!(sent, serde_json::from_str::<Value>(&auto(3)).unwrap());
}

/// An ask of thread `s`, with what `more` adds.
async fn ask_user(far: &mut Far, seen: &mut Seen, mut event: Value, request: &str) {
    event["request_id"] = request.into();
    far.say(json!({"type":"event","session_id":"s","seq":1,"event":event}))
        .await;
    let heard = seen.next().await.unwrap();
    assert_eq!(heard["message"]["event"]["request_id"], request);
}

#[tokio::test]
async fn an_approval_an_answer_and_a_mode_go_through_on_an_open_thread() {
    let (links, id, mut far, mut seen, mut shown) = asking().await;
    let approval = json!({"kind":"approval_needed","tool":"Bash","input":{"command":"ls"},
        "always":"ls","always_scopes":["session","folder"]});
    let question = json!({"kind":"question","questions":[{"question":"Which?","header":"",
        "multi_select":false,"options":[{"label":"Red","description":""}]}]});
    ask_user(&mut far, &mut seen, approval.clone(), "r1").await;
    let approve = |id: u64, request: &str, decision: &str| {
        json!({"id":id,"type":"session.approve","session_id":"s","request_id":request,
               "decision":decision})
    };
    // Too soon after it came up, then allowed without a dialog.
    links.send(id, &approve(2, "r1", "allow").to_string(), Reach::Page);
    assert_eq!(refused(&mut seen).await.1, "forbidden");
    let guard = Duration::from_millis(1050);
    tokio::time::sleep(guard).await;
    let allow = approve(3, "r1", "allow");
    links.send(id, &allow.to_string(), Reach::Page);
    assert_eq!(far.line().await.unwrap(), allow);
    let gone = json!({"kind":"approval_resolved"});
    ask_user(&mut far, &mut seen, gone.clone(), "r1").await;

    ask_user(&mut far, &mut seen, question, "r2").await;
    tokio::time::sleep(guard).await;
    let answer = json!({"id":4,"type":"session.answer","session_id":"s","request_id":"r2",
                        "answers":{"Which?":"Red"}});
    links.send(id, &answer.to_string(), Reach::Page);
    assert_eq!(far.line().await.unwrap(), answer);
    ask_user(&mut far, &mut seen, gone.clone(), "r2").await;

    // For the whole folder it needs the user's yes.
    ask_user(&mut far, &mut seen, approval.clone(), "r3").await;
    tokio::time::sleep(guard).await;
    let mut always = approve(5, "r3", "always");
    always["scope"] = "folder".into();
    links.send(id, &always.to_string(), Reach::Page);
    asked(&mut shown).await.send(YES).unwrap();
    assert_eq!(far.line().await.unwrap(), always);
    ask_user(&mut far, &mut seen, gone.clone(), "r3").await;

    // Answered elsewhere while the dialog is up: the yes sends nothing.
    ask_user(&mut far, &mut seen, approval, "r4").await;
    tokio::time::sleep(guard).await;
    always["request_id"] = "r4".into();
    always["id"] = 6.into();
    links.send(id, &always.to_string(), Reach::Page);
    let yes = asked(&mut shown).await;
    ask_user(&mut far, &mut seen, gone, "r4").await;
    yes.send(YES).unwrap();
    let (n, code, _) = refused(&mut seen).await;
    assert_eq!((n, code.as_str()), (6, "forbidden"));

    links.send(id, &auto(7), Reach::Page);
    let Some(Shown::Confirm(question, yes)) = timeout(WAIT, shown.recv()).await.unwrap() else {
        panic!("no question");
    };
    assert!(question.text.contains("│ /a"), "{}", question.text);
    yes.send(YES).unwrap();
    assert_eq!(far.line().await.unwrap()["type"], "session.set_mode");
}

#[tokio::test]
async fn a_no_or_no_answer_is_declined_and_frees_the_id() {
    let (links, id, mut far, mut seen, mut shown) = asking().await;
    links.send(id, &auto(3), Reach::Page);
    asked(&mut shown).await.send(Answer::No).unwrap();
    let (n, code, why) = refused(&mut seen).await;
    assert_eq!((n, code.as_str()), (3, "forbidden"));
    assert!(why.starts_with("declined"), "{why}");

    links.send(id, &auto(3), Reach::Page);
    drop(asked(&mut shown).await);
    let (n, _, why) = refused(&mut seen).await;
    assert!(n == 3 && why.starts_with("declined"), "{why}");

    links.send(id, &ask(3), Reach::Page);
    assert_eq!(far.line().await.unwrap()["type"], "sessions.list");
}

#[tokio::test]
async fn a_yes_as_the_box_comes_up_sends_nothing() {
    let (links, id, mut far, mut seen, mut shown) = asking().await;
    links.send(id, &auto(3), Reach::Page);
    let soon = Answer::Yes(GUARD - Duration::from_millis(1));
    asked(&mut shown).await.send(soon).unwrap();
    let (n, code, why) = refused(&mut seen).await;
    assert_eq!((n, code.as_str()), (3, "forbidden"));
    assert!(why.contains("less than a second"), "{why}");
    links.send(id, &auto(4), Reach::Page);
    asked(&mut shown).await.send(YES).unwrap();
    assert_eq!(far.line().await.unwrap()["id"], 4);
}

#[tokio::test]
async fn after_noes_in_a_row_no_dialog_comes_up_for_a_while() {
    let (links, id, _far, mut seen, mut shown) = asking().await;
    for n in 2..4 {
        links.send(id, &auto(n), Reach::Page);
        asked(&mut shown).await.send(Answer::No).unwrap();
        assert_eq!(refused(&mut seen).await.0, n);
    }
    for n in 4..50 {
        links.send(id, &auto(n), Reach::Page);
        let (refused, code, _) = refused(&mut seen).await;
        assert_eq!((refused, code.as_str()), (n, "busy"));
        assert!(links.pick_folder().await.is_err());
    }
    assert!(shown.try_recv().is_err());
    // Not for good.
    tokio::time::sleep(PAUSE).await;
    links.send(id, &auto(50), Reach::Page);
    asked(&mut shown).await;
}

#[test]
fn the_pause_grows_with_each_no_and_ends_with_a_yes() {
    let start = Instant::now();
    let mut now = start;
    let mut noes = Noes::default();
    assert!(noes.over(now));
    for pause in [0, 1, 2, 4, 8, 16, 30, 30, 30] {
        noes.answered(false, now);
        let pause = Duration::from_secs(pause);
        let before = pause.checked_sub(Duration::from_millis(1));
        assert!(before.is_none_or(|before| !noes.over(now + before)));
        now += pause;
        assert!(noes.over(now), "{pause:?}");
    }
    noes.answered(true, now);
    noes.answered(false, now);
    assert!(noes.over(now), "the first no after a yes");
    noes.answered(false, now);
    assert!(!noes.over(now));
    noes.answered(false, now + FORGOTTEN);
    assert!(noes.over(now + FORGOTTEN), "long after the last");
    noes.count = u32::MAX - 1;
    noes.answered(false, now + FORGOTTEN);
    assert!(!noes.over(now + FORGOTTEN));
}

#[tokio::test]
async fn one_box_shows_at_a_time_whatever_the_link() {
    let (links, id, mut far, mut seen, mut shown) = asking().await;
    let (other, _far, mut seen_other) = opened(&links).await;
    links.send(id, &auto(3), Reach::Page);
    links.send(id, &auto(4), Reach::Page);
    links.send(other, &auto(5), Reach::Page);
    let (n, code, _) = refused(&mut seen).await;
    assert_eq!((n, code.as_str()), (4, "busy"));
    let (n, code, _) = refused(&mut seen_other).await;
    assert_eq!((n, code.as_str()), (5, "busy"));
    assert!(links.pick_folder().await.is_err());

    // A held id is taken: the yes must be for one request only.
    links.send(id, &ask(3), Reach::Page);
    let (n, code, _) = refused(&mut seen).await;
    assert_eq!((n, code.as_str()), (3, "bad_request"));

    asked(&mut shown).await.send(YES).unwrap();
    assert_eq!(far.line().await.unwrap()["type"], "session.set_mode");
    assert!(shown.try_recv().is_err());
    links.send(id, &auto(6), Reach::Page);
    asked(&mut shown).await;
}

#[tokio::test]
async fn a_yes_to_what_is_gone_by_then_sends_nothing() {
    let (links, id, mut far, mut seen, mut shown) = asking().await;
    links.send(id, &auto(3), Reach::Page);
    let yes = asked(&mut shown).await;
    let leave = json!({"id":4,"type":"session.detach","session_id":"s"});
    links.send(id, &leave.to_string(), Reach::Page);
    assert_eq!(far.line().await.unwrap()["id"], 4);
    far.say(json!({"type":"ok","id":4,"result":{}})).await;
    assert_eq!(seen.next().await.unwrap()["message"]["id"], 4);
    yes.send(YES).unwrap();
    let (n, _, why) = refused(&mut seen).await;
    assert_eq!(n, 3);
    assert!(!why.starts_with("declined"), "{why}");
    links.send(id, &ask(5), Reach::Page);
    assert_eq!(far.line().await.unwrap()["id"], 5);
}

#[tokio::test]
async fn a_link_that_ends_drops_what_it_held() {
    let (links, id, mut far, mut seen, mut shown) = asking().await;
    links.send(id, &auto(3), Reach::Page);
    let yes = asked(&mut shown).await;
    links.close(id);
    assert_eq!(far.line().await, None);
    assert_eq!(seen.next().await, None);

    // The box is still up: no second one until it is answered, and its yes
    // is not for the link that came after.
    let (next, mut far, mut seen) = opened(&links).await;
    links.send(next, &auto(3), Reach::Page);
    let (_, code, _) = refused(&mut seen).await;
    assert_eq!(code, "busy");
    yes.send(YES).unwrap();
    drop(timeout(WAIT, links.asker.turn.lock()).await.unwrap());
    links.send(next, &ask(4), Reach::Page);
    assert_eq!(far.line().await.unwrap()["id"], 4);
    links.close(next);
    assert_eq!(far.line().await, None);
}

#[tokio::test]
async fn messages_waiting_for_the_server_are_bounded_in_bytes() {
    let (links, id, mut far, mut seen, _shown) = asking().await;
    let text = "x".repeat(MAX_SEND - 1024);
    let send =
        |n: u64| json!({"id":n,"type":"session.send","session_id":"s","text":text}).to_string();
    for n in 2..5 {
        links.send(id, &send(n), Reach::Later);
    }
    let (n, code, _) = refused(&mut seen).await;
    assert_eq!((n, code.as_str()), (4, "overloaded"));
    // A small one still fits, and room comes back once they are written.
    links.send(id, &ask(5), Reach::Page);
    for n in [2, 3, 5] {
        assert_eq!(far.line().await.unwrap()["id"], n);
    }
    links.send(id, &send(4), Reach::Later);
    assert_eq!(far.line().await.unwrap()["id"], 4);
}

#[tokio::test]
async fn one_too_large_is_refused_with_its_id_and_the_link_goes_on() {
    let (links, id, mut far, mut seen) = link(1 << 16);
    let long = json!({"type":"view.resync","view":"x".repeat(1 << 20),"id":7});
    links.send(id, &long.to_string(), Reach::Page);
    let (n, code, _) = refused(&mut seen).await;
    assert_eq!((n, code.as_str()), (7, "too_large"));
    links.send(id, &ask(8), Reach::Page);
    assert_eq!(far.line().await.unwrap()["id"], 8);
}

/// Says hello to a server that answers with what `reply` makes of the
/// hello and the proof it asks for.
async fn greet(reply: impl Fn(&Value, String) -> Value) -> (Value, Result<HelloOk, OpenError>) {
    let again = |_: &Value, _: String| panic!("said hello again");
    let (said, _, greeted) = greet_twice(reply, again).await;
    (said, greeted)
}

/// The same with a server that answers a second connection with `again`:
/// both hellos (the second null if there was none), and how it ended.
async fn greet_twice(
    reply: impl Fn(&Value, String) -> Value,
    again: impl Fn(&Value, String) -> Value,
) -> (Value, Value, Result<HelloOk, OpenError>) {
    let address = Address {
        home: PathBuf::from("home"),
        endpoint: PathBuf::from("home/h7.sock"),
        key: "ab".repeat(32),
    };
    let (client, mut far) = pair(1 << 16);
    let (second, mut far_again) = pair(1 << 16);
    let declared = Declared {
        caps: ["ui.list", "debug", "debug.lock", "view"]
            .map(Into::into)
            .into(),
        view: Some(ViewCaps {
            components: vec!["Text".into()],
            surfaces: vec!["segment".into()],
            ..ViewCaps::default()
        }),
    };
    let server = async {
        let hello = far.line().await.unwrap();
        let proof = transport::proof(&address.key, hello["nonce"].as_str().unwrap());
        far.say(reply(&hello, proof)).await;
        let Some(hello_again) = far_again.line().await else {
            return (hello, Value::Null);
        };
        let proof = transport::proof(&address.key, hello_again["nonce"].as_str().unwrap());
        far_again.say(again(&hello_again, proof)).await;
        (hello, hello_again)
    };
    let greeted = hello(client, &address, declared, || async { Ok(second) });
    let greeted = async { greeted.await.map(|(_, hello)| hello) };
    let (greeted, (said, said_again)) = tokio::join!(greeted, server);
    (said, said_again, greeted)
}

#[tokio::test]
async fn the_hello_is_a_desktop_s_with_the_page_s_caps_but_no_debug() {
    let (said, greeted) = greet(|hello, proof| {
        json!({"type":"hello_ok","id":hello["id"],"protocol":8,"server_version":"0.5.0",
               "epoch":3,"conn":4,"caps":["view"],"proof":proof})
    })
    .await;
    assert_eq!(said["id"], 1);
    assert_eq!(said["client"], "h7-desktop");
    let declaration = &said["declaration"];
    assert_eq!(declaration["kind"], "desktop");
    assert_eq!(declaration["name"], "h7-desktop");
    assert_eq!(declaration["caps"], json!(["ui.list", "view"]));
    assert_eq!(declaration["view"]["surfaces"], json!(["segment"]));
    let hello = serde_json::to_value(greeted.unwrap()).unwrap();
    assert_eq!(
        hello,
        json!({"protocol":8,"server_version":"0.5.0","epoch":3,"conn":4,"caps":["view"]})
    );
}

#[tokio::test]
async fn a_hello_that_fails_says_which_way() {
    let (_, wrong) = greet(|hello, _| {
        json!({"type":"hello_ok","id":hello["id"],"protocol":8,"server_version":"0",
               "epoch":1,"caps":[],"proof":"wrong"})
    })
    .await;
    assert_eq!(wrong.unwrap_err().kind, Kind::NotOurs);
    let update_app = "Install a newer H7 desktop app";
    let update_server = "Run `h7 update`, then `h7 stop`";
    for (theirs, says, not) in [
        // Stopped, the installed H7 would start the same server again.
        ("9 to 10", update_app, "h7 stop"),
        ("99999999999", update_app, "h7 stop"),
        ("5", update_server, update_app),
        ("8", update_server, update_app),
    ] {
        let (_, other) = greet(|hello, _| {
            json!({"type":"error","id":hello["id"],"code":"protocol_mismatch",
                   "message":format!("the server speaks protocol {theirs}, not 8")})
        })
        .await;
        let other = serde_json::to_value(other.unwrap_err()).unwrap();
        assert_eq!(other["kind"], "protocol_mismatch");
        let message = other["message"].as_str().unwrap();
        assert!(message.starts_with("h7-server is another version"));
        assert!(
            message.contains(says) && !message.contains(not),
            "{message}"
        );
    }
}

#[tokio::test]
async fn a_server_that_speaks_only_protocol_6_is_spoken_to_in_6() {
    let refuse = |hello: &Value, _: String| {
        json!({"type":"error","id":hello["id"],"code":"protocol_mismatch",
               "message":"the server speaks protocol 6, not 8"})
    };
    let (first, second, greeted) = greet_twice(refuse, |hello, proof| {
        json!({"type":"hello_ok","id":hello["id"],"protocol":6,"server_version":"0.2.1",
               "epoch":1,"proof":proof})
    })
    .await;
    assert_eq!(first["protocol"], 8);
    assert_eq!(second["protocol"], 6);
    assert!(second.get("declaration").is_none() && second.get("min_protocol").is_none());
    assert_eq!(greeted.unwrap().protocol, 6);

    // The server that answers the second time must know the key too.
    let (_, _, greeted) = greet_twice(refuse, |hello, _| {
        json!({"type":"hello_ok","id":hello["id"],"protocol":6,"server_version":"0.2.1",
               "epoch":1,"proof":"wrong"})
    })
    .await;
    assert_eq!(greeted.unwrap_err().kind, Kind::NotOurs);
}

#[tokio::test]
async fn a_folder_that_was_picked_is_remembered_and_only_one_dialog_shows() {
    let (dialogs, mut shown) = fake();
    let links = Arc::new(Links::new(Arc::new(dialogs)));
    let picking = tokio::spawn({
        let links = links.clone();
        async move { links.pick_folder().await }
    });
    let Some(Shown::PickFolder(pick)) = timeout(WAIT, shown.recv()).await.unwrap() else {
        panic!("no picker");
    };
    assert!(links.pick_folder().await.is_err());
    pick.send(Some("/a/folder".into())).unwrap();
    assert_eq!(picking.await.unwrap(), Ok(Some("/a/folder".into())));
    assert!(links.picked().has("/a/folder"));
}

#[tokio::test]
async fn files_are_listed_only_where_a_new_thread_may_start() {
    let temp = tempfile::tempdir().unwrap();
    for name in ["picked/a", "thread/b", "other/c", "picked/sub/d"] {
        let file = temp.path().join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, "").unwrap();
    }
    let at = |name: &str| temp.path().join(name).to_str().unwrap().to_owned();
    let (links, id, mut far, mut seen) = link(1 << 16);
    let files = async |name: &str| links.list_files(at(name)).await.map(|listed| listed.files);
    let refused = Err(UNKNOWN_FOLDER.to_owned());
    for name in ["picked", "thread", "other"] {
        assert_eq!(files(name).await, refused, "{name}");
    }
    links.picked().add(at("picked"));
    assert_eq!(files("picked").await.unwrap(), ["a", "sub/d"]);
    let sessions = json!([{"session_id":"s","cwd":at("thread")}]);
    far.say(json!({"type":"sessions_changed","sessions":sessions}))
        .await;
    seen.next().await.unwrap();
    assert_eq!(files("thread").await.unwrap(), ["b"]);
    // Not one near it, over it or below it, however it is written.
    for name in [
        "",
        "other",
        "picked/sub",
        "picked/../other",
        "picked/.",
        "picke",
    ] {
        assert_eq!(files(name).await, refused, "{name}");
    }
    for name in ["", ".", "picked", "~"] {
        let listed = links.list_files(name.into()).await;
        assert_eq!(listed, Err(UNKNOWN_FOLDER.into()), "{name}");
    }

    // One walk at a time.
    let walking = links.listing.clone().try_lock_owned().unwrap();
    assert!(files("picked").await.unwrap_err().starts_with("busy"));
    drop(walking);
    assert!(files("picked").await.is_ok());

    // A thread's folder is known for as long as its link is there.
    links.close(id);
    assert_eq!(files("thread").await, refused);
    assert!(files("picked").await.is_ok());

    // The smoke run's folder is a new thread's, but not one to list.
    links.picked().add("/".into());
    assert!(links.list_files("/".into()).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn a_stuck_list_of_files_is_given_up_but_not_joined_by_another() {
    let links = Arc::new(Links::new(Arc::new(fake().0)));
    links.picked().add("/stuck".into());
    let none = || Listed {
        files: Vec::new(),
        more: false,
    };
    let another = async || links.list_with("/stuck".into(), move |_| Ok(none())).await;

    // A walk that goes on until `go_on` is dropped.
    let (go_on, stuck) = std::sync::mpsc::channel::<()>();
    let (tell, walking) = oneshot::channel();
    let first = tokio::spawn({
        let links = links.clone();
        async move {
            let walk = move |_: &Path| {
                let _ = tell.send(());
                let _ = stuck.recv();
                Ok(none())
            };
            links.list_with("/stuck".into(), walk).await
        }
    });
    walking.await.unwrap();
    assert!(another().await.unwrap_err().starts_with("busy"));

    // The clock stands still but for this, as a blocking task runs.
    tokio::time::advance(FILES - Duration::from_secs(1)).await;
    for _ in 0..5 {
        tokio::task::yield_now().await;
    }
    assert!(!first.is_finished());
    tokio::time::advance(Duration::from_secs(2)).await;
    let gave_up = first.await.unwrap();
    assert_eq!(gave_up, Err("that folder takes too long to read".into()));

    // The page has its answer; the walk is still there.
    assert!(another().await.unwrap_err().starts_with("busy"));
    drop(go_on);
    drop(links.listing.lock().await);
    assert_eq!(another().await, Ok(none()));
}
