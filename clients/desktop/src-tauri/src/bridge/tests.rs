#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use h7_protocol::transport;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};
use tokio::time::timeout;

use super::*;

const WAIT: Duration = Duration::from_secs(10);
const ALLOWED: &[&str] = &["sessions.list"];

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
    let links = Arc::new(Links::default());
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
        links.send(id, &ask(n), ALLOWED);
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
    links.send(id, "{\"id\":7,\"type\":\"server.stop\"}\n", ALLOWED);
    let refused = seen.next().await.unwrap();
    assert_eq!(refused["message"]["type"], "error");
    assert_eq!(refused["message"]["id"], 7);
    assert_eq!(refused["message"]["code"], "forbidden");
    links.send(id, &ask(8), ALLOWED);
    assert_eq!(far.line().await.unwrap()["id"], 8);
}

#[test]
fn a_line_cannot_hide_a_second_request() {
    // Two messages in one line, and a type given twice.
    let two = "{\"id\":2,\"type\":\"sessions.list\"}\n{\"id\":3,\"type\":\"server.stop\"}\n";
    assert_eq!(check(two, ALLOWED).unwrap_err().1, ErrorCode::BadRequest);
    let twice = "{\"id\":2,\"type\":\"sessions.list\",\"type\":\"server.stop\"}";
    assert_eq!(check(twice, ALLOWED).unwrap_err().1, ErrorCode::Forbidden);
    let twice = "{\"id\":2,\"type\":\"server.stop\",\"type\":\"sessions.list\"}";
    assert!(!check(twice, ALLOWED).unwrap().to_string().contains("stop"));
    assert_eq!(check("[]", ALLOWED).unwrap_err().1, ErrorCode::BadRequest);
    let long = format!("\"{}\"", "x".repeat(MAX_REQUEST));
    assert_eq!(check(&long, ALLOWED).unwrap_err().1, ErrorCode::TooLarge);
}

#[tokio::test]
async fn a_server_that_closes_ends_the_link_once_and_last() {
    let (links, id, mut far, mut seen) = link(1 << 16);
    far.say(json!({"type":"server_stopping"})).await;
    drop(far);
    let last = seen.next().await.unwrap();
    assert_eq!(last["message"]["type"], "server_stopping");
    assert_eq!(seen.next().await.unwrap(), json!({"type":"closed"}));
    links.send(id, "{\"id\":7,\"type\":\"server.stop\"}", ALLOWED);
    assert_eq!(seen.next().await, None);
}

// The page writes as the server goes: what it said last must still arrive,
// or the page takes a stop on purpose for a crash and starts a new server.
#[tokio::test]
async fn a_write_that_fails_still_reads_what_the_server_said_last() {
    for _ in 0..50 {
        let (links, id, mut far, mut seen) = link(1 << 16);
        far.say(json!({"type":"server_stopping"})).await;
        links.send(id, &ask(2), ALLOWED);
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
    links.send(id, &ask(2), ALLOWED);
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
    links.send(id, &ask(2), ALLOWED);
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
    let (links, id, _far, mut seen) = link(1);
    for n in 0..QUEUE as u64 + 10 {
        links.send(id, &ask(n), ALLOWED);
    }
    let refused = seen.next().await.unwrap();
    assert_eq!(refused["message"]["code"], "overloaded");
    assert_eq!(refused["message"]["retry"], true);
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
    for theirs in ["9 to 10", "5", "8", "99999999999"] {
        let (_, other) = greet(|hello, _| {
            json!({"type":"error","id":hello["id"],"code":"protocol_mismatch",
                   "message":format!("the server speaks protocol {theirs}, not 8")})
        })
        .await;
        let other = serde_json::to_value(other.unwrap_err()).unwrap();
        assert_eq!(other["kind"], "protocol_mismatch");
        assert!(other["message"].as_str().unwrap().contains("h7 stop"));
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
