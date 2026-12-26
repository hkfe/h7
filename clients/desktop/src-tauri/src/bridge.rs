//! The links between the page and h7-server: one task per connection,
//! which owns the client, writes what the page sends and hands on what the
//! server says, in order.
//!
//! Nothing here grows without end. The page's requests wait in a short
//! queue, and one too many is refused. The server's messages are read only
//! while the page keeps up: past that they wait in the server, which lets
//! a client go that stopped reading.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use h7_client::{Client, HelloOpts, ServerError};
use h7_protocol::view::ViewCaps;
use h7_protocol::{ClientKind, ErrorCode, MIN_PROTOCOL, PROTOCOL, ServerMessage};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

use crate::address::Address;
use crate::app::VERSION;
use crate::error::{Kind, OpenError};

/// How long the hello may take: a server that accepts the connection but
/// never answers would otherwise keep the page waiting.
const HANDSHAKE: Duration = Duration::from_secs(15);

/// How long writing one request may take before the connection is given up.
const WRITE: Duration = Duration::from_secs(10);

/// How long one read waits. Only a turn of the loop: a quiet server is
/// not an error.
const READ: Duration = Duration::from_secs(60);

/// How long what the server said last is read for, once it takes no more.
const LAST_WORDS: Duration = Duration::from_secs(1);

/// The most requests waiting to be written.
const QUEUE: usize = 256;

/// The longest line the page may send: no request it is allowed is near it.
const MAX_REQUEST: usize = 256 * 1024;

/// What the page may have unread before the link waits for it.
const UNREAD_BYTES: usize = 4 * 1024 * 1024;
const UNREAD_MESSAGES: usize = 1000;

/// What the page understands; who it is, the link adds.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Declared {
    pub caps: Vec<String>,
    #[serde(default)]
    pub view: Option<ViewCaps>,
}

/// The server's `hello_ok`, without its proof: that was checked.
#[derive(Debug, Clone, Serialize)]
pub struct HelloOk {
    pub protocol: u32,
    pub server_version: String,
    pub epoch: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conn: Option<u64>,
    pub caps: Vec<String>,
}

/// Where a link's messages go: the page's channel, or a test's.
pub trait Page: Send + Sync + 'static {
    /// Hands on one message, as JSON; false once the page is gone.
    fn send(&self, json: String) -> bool;
    /// Resolves (or is dropped) once the page has taken all sent so far.
    fn caught_up(&self) -> oneshot::Receiver<()>;
    /// The page says it has.
    fn has_caught_up(&self);
}

/// Asks the page to say when it has taken everything before this.
pub const CAUGHT_UP: &str = r#"{"type":"caught_up"}"#;

/// What the channel carries, besides [`CAUGHT_UP`].
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ToPage<'a, M: Serialize> {
    Message {
        message: &'a M,
    },
    /// Once, and last.
    Closed {
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
}

fn to_json<M: Serialize>(message: &ToPage<'_, M>) -> String {
    // Messages are plain JSON values: writing one as text cannot fail.
    serde_json::to_string(message).unwrap_or_else(|_| "null".into())
}

/// Says hello as the desktop app, on the page's behalf, and checks the
/// server knows the home's key. A server that speaks only an older protocol
/// this app also speaks (6: an h7-server 0.2) is served in it, as the TUI
/// does, on the connection `again` opens: the refused one is closed.
pub async fn hello<F>(
    mut client: Client,
    address: &Address,
    declared: Declared,
    again: impl FnOnce() -> F,
) -> Result<(Client, HelloOk), OpenError>
where
    F: Future<Output = Result<Client, OpenError>>,
{
    let mut opts = HelloOpts::new("h7-desktop", VERSION).kind(ClientKind::Desktop);
    opts.key = Some(address.key.clone());
    if let Some(declaration) = &mut opts.declaration {
        // The debug tap shows every client's messages: not the page's to ask.
        declaration.caps = (declared.caps.into_iter())
            .filter(|cap| cap != "debug" && !cap.starts_with("debug."))
            .collect();
        declaration.view = declared.view;
    }
    client.set_wait(HANDSHAKE);
    let mut answer = client.hello(opts.clone()).await;
    if let Some(older) = answer.as_ref().err().and_then(older_protocol) {
        client = again().await?;
        client.set_wait(HANDSHAKE);
        answer = client.hello(opts.only(older)).await;
    }
    let hello = answer.map_err(|e| hello_error(e, address))?;
    client.set_wait(WRITE);
    let hello = HelloOk {
        protocol: hello.protocol,
        server_version: hello.server_version,
        epoch: hello.epoch,
        conn: hello.conn,
        caps: hello.caps,
    };
    Ok((client, hello))
}

/// The protocol to try next with a server that refused ours: the lowest it
/// says it speaks ("speaks protocol 6"), if it is an older one we speak too.
fn older_protocol(error: &ServerError) -> Option<u32> {
    let ServerError::Refused {
        code: ErrorCode::ProtocolMismatch,
        message,
        ..
    } = error
    else {
        return None;
    };
    let (_, rest) = message.split_once("speaks protocol ")?;
    let digits = rest.split(|c: char| !c.is_ascii_digit()).next()?;
    let theirs = digits.parse().ok()?;
    (MIN_PROTOCOL..PROTOCOL).contains(&theirs).then_some(theirs)
}

fn hello_error(error: ServerError, address: &Address) -> OpenError {
    let at = address.endpoint.display();
    match error {
        ServerError::NotOurServer => OpenError::new(
            Kind::NotOurs,
            format!("what answers at {at} is not this home's h7-server: it does not know its key"),
        ),
        ServerError::Refused {
            code: ErrorCode::ProtocolMismatch,
            message,
            ..
        } => OpenError::new(
            Kind::ProtocolMismatch,
            format!(
                "h7-server is another version ({message}); stop it with `h7 stop` and open H7 again"
            ),
        ),
        ServerError::TimedOut => OpenError::failed(format!(
            "h7-server at {at} did not answer hello within {} s: it may be stuck. \
             Run `h7 stop`; if that hangs too, end the h7-server process",
            HANDSHAKE.as_secs()
        )),
        other => OpenError::failed(format!("h7-server at {at} refused the hello: {other}")),
    }
}

/// The open links, by number.
#[derive(Default)]
pub struct Links {
    open: Mutex<Open>,
}

#[derive(Default)]
struct Open {
    last: u32,
    /// How often the page went (a reload, a close): a link asked for
    /// before that is nobody's.
    page_load: u64,
    links: HashMap<u32, Link>,
}

/// Dropping it ends the link: its task writes what is queued, then goes.
struct Link {
    requests: mpsc::Sender<Value>,
    page: Arc<dyn Page>,
}

impl Links {
    fn open(&self) -> MutexGuard<'_, Open> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Which page is up, for [`Links::add`].
    pub fn page_load(&self) -> u64 {
        self.open().page_load
    }

    /// Runs a link over `client`, which has said hello, and returns its
    /// number. None if the page that asked for it has gone meanwhile.
    pub fn add(self: &Arc<Self>, page_load: u64, client: Client, page: impl Page) -> Option<u32> {
        let (requests, queue) = mpsc::channel(QUEUE);
        let page: Arc<dyn Page> = Arc::new(page);
        let id = {
            let mut open = self.open();
            if open.page_load != page_load {
                return None;
            }
            open.last += 1;
            let id = open.last;
            let link = Link {
                requests,
                page: page.clone(),
            };
            open.links.insert(id, link);
            id
        };
        let links = self.clone();
        tokio::spawn(async move {
            let end = run(client, queue, &*page).await;
            // Out of the list first, so no refusal can follow `closed`.
            let closed_by_page = links.open().links.remove(&id).is_none();
            if let End::Lost(error) = end
                && !closed_by_page
            {
                page.send(to_json(&ToPage::<Value>::Closed { error }));
            }
        });
        Some(id)
    }

    /// Queues the page's `line` for the server. One that is not a request
    /// of an `allowed` type is answered with an error instead. A link that
    /// has ended takes nothing: its `closed` says so.
    pub fn send(&self, link: u32, line: &str, allowed: &[&str]) {
        let open = self.open();
        let Some(link) = open.links.get(&link) else {
            return;
        };
        let (id, code, why, retry) = match check(line, allowed) {
            Ok(request) => {
                let id = request["id"].as_u64();
                match link.requests.try_send(request) {
                    Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => return,
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        let why = format!("{QUEUE} requests wait for h7-server already");
                        (id, ErrorCode::Overloaded, why, true)
                    }
                }
            }
            Err((id, code, why)) => (id, code, why, false),
        };
        let refusal = ServerMessage::Error {
            id,
            code,
            message: why,
            retry,
            after_ms: None,
            details: None,
        };
        link.page
            .send(to_json(&ToPage::Message { message: &refusal }));
    }

    /// The page has taken all it was sent before it was asked.
    pub fn caught_up(&self, link: u32) {
        if let Some(link) = self.open().links.get(&link) {
            link.page.has_caught_up();
        }
    }

    /// Ends a link; the page hears nothing more of it.
    pub fn close(&self, link: u32) {
        self.open().links.remove(&link);
    }

    /// Ends every link: the page went.
    pub fn close_all(&self) {
        let mut open = self.open();
        open.page_load += 1;
        open.links.clear();
    }
}

/// The request in `line`, if the page may send it; else the id to answer,
/// and why not. What is written is this parsed value, never `line` itself:
/// a line break or a second `type` hidden in it would otherwise get past.
fn check(line: &str, allowed: &[&str]) -> Result<Value, (Option<u64>, ErrorCode, String)> {
    if line.len() > MAX_REQUEST {
        let why = format!("a request over {MAX_REQUEST} bytes");
        return Err((None, ErrorCode::TooLarge, why));
    }
    let request: Value = serde_json::from_str(line)
        .map_err(|e| (None, ErrorCode::BadRequest, format!("not a message: {e}")))?;
    let Some(id) = request["id"].as_u64() else {
        return Err((None, ErrorCode::BadRequest, "a request has an id".into()));
    };
    match request["type"].as_str() {
        Some(kind) if allowed.contains(&kind) => Ok(request),
        kind => {
            let why = format!("the app may not send {}", kind.unwrap_or("this"));
            Err((Some(id), ErrorCode::Forbidden, why))
        }
    }
}

/// How a link ended.
enum End {
    /// The page closed it, or is gone.
    Page,
    /// The server's side did: why, if it failed.
    Lost(Option<String>),
}

/// The server closing the connection is an end, not a failure.
fn lost(error: ServerError) -> End {
    let closed = match &error {
        ServerError::Closed => true,
        ServerError::Io(e) => hung_up(e),
        _ => false,
    };
    End::Lost((!closed).then(|| error.to_string()))
}

fn hung_up(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset | io::ErrorKind::UnexpectedEof
    )
}

/// What the page was sent and may not have taken yet.
#[derive(Default)]
struct Unread {
    bytes: usize,
    messages: usize,
    /// Set while the link waits for the page.
    waiting: Option<oneshot::Receiver<()>>,
}

impl Unread {
    /// Hands `message` on; false once the page is gone.
    fn send(&mut self, page: &dyn Page, message: &Value) -> bool {
        let json = to_json(&ToPage::Message { message });
        self.bytes += json.len();
        self.messages += 1;
        if !page.send(json) {
            return false;
        }
        if self.bytes >= UNREAD_BYTES || self.messages >= UNREAD_MESSAGES {
            self.waiting = Some(page.caught_up());
        }
        true
    }

    /// Resolves once the page has caught up; never if it was not behind.
    async fn caught_up(&mut self) {
        match &mut self.waiting {
            Some(told) => {
                // Dropped unanswered: there is nothing to wait for.
                let _ = told.await;
            }
            None => std::future::pending().await,
        }
        *self = Unread::default();
    }
}

async fn run(mut client: Client, mut queue: mpsc::Receiver<Value>, page: &dyn Page) -> End {
    let mut unread = Unread::default();
    loop {
        let behind = unread.waiting.is_some();
        // Only waits are raced here, each safe to drop part-way. Writes
        // run to their end below: half a line would break the stream.
        tokio::select! {
            request = queue.recv() => {
                let Some(request) = request else { return End::Page };
                if let Err(e) = client.send(&request).await {
                    // It may have said why before it closed: `server_stopping`.
                    if matches!(e, ServerError::Io(_)) {
                        while let Ok(message) = client.next_value_within(LAST_WORDS).await {
                            if !unread.send(page, &message) {
                                return End::Page;
                            }
                        }
                    }
                    return lost(e);
                }
            }
            message = client.next_value_within(READ), if !behind => match message {
                Ok(message) => {
                    if !unread.send(page, &message) {
                        return End::Page;
                    }
                }
                Err(ServerError::TimedOut) => {}
                Err(e) => return lost(e),
            },
            () = unread.caught_up(), if behind => {}
        }
    }
}

#[cfg(test)]
mod tests;
