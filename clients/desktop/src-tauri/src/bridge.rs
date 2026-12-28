//! The links between the page and h7-server: one task per connection,
//! which owns the client, writes what the page sends and hands on what the
//! server says, in order. Each link has a [`Gate`]: it hears what the server
//! says and decides which of the page's requests go on.
//!
//! Nothing here grows without end. The page's requests wait in a queue
//! short in number and bytes, and one too many is refused. The server's
//! messages are read only while the page keeps up: past that they wait in
//! the server, which lets a client go that stopped reading.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use h7_client::{Client, HelloOpts, ServerError};
use h7_protocol::view::ViewCaps;
use h7_protocol::{ClientKind, ErrorCode, MIN_PROTOCOL, PROTOCOL, ServerMessage};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::runtime::Handle;
use tokio::sync::{OwnedMutexGuard, OwnedSemaphorePermit, Semaphore, mpsc, oneshot};

use crate::address::Address;
use crate::app::VERSION;
use crate::dialogs::{Answer, Dialogs, GUARD, Question};
use crate::error::{Kind, OpenError};
use crate::files::{self, Listed};
use crate::gate::{Gate, Line, MAX_SEND, Picked, Reach, Request, UNKNOWN_FOLDER, Verdict};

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

/// The most bytes of them: two of the largest messages and small ones.
const QUEUE_BYTES: usize = 2 * MAX_SEND + 4 * 1024 * 1024;

/// How long no dialog comes up after the second no in a row; it doubles
/// with each one more, up to the longest.
const PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(30);

/// How long after a no the next one is not in a row with it.
const FORGOTTEN: Duration = Duration::from_secs(120);

/// How long the page waits for a list of files. The walk ends itself long
/// before, but not while a network drive keeps it waiting.
const FILES: Duration = Duration::from_secs(10);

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
    let theirs = lowest_protocol(message)?.try_into().ok()?;
    (MIN_PROTOCOL..PROTOCOL).contains(&theirs).then_some(theirs)
}

/// The lowest protocol a server that refused ours says it speaks.
fn lowest_protocol(message: &str) -> Option<u64> {
    let (_, rest) = message.split_once("speaks protocol ")?;
    let digits = rest.split(|c: char| !c.is_ascii_digit()).next()?;
    digits.parse().ok()
}

/// What to do about a server that shares no protocol with this app: the
/// README's "Which server it uses" says the same. A newer one is not to be
/// stopped: the installed H7 would start the same again.
fn other_version(message: &str) -> String {
    match lowest_protocol(message) {
        Some(theirs) if theirs > u64::from(PROTOCOL) => format!(
            "h7-server is another version: this H7 is older than h7-server, which speaks \
             protocol {theirs} and not {PROTOCOL}. Install a newer H7 desktop app; `h7 update` \
             does not touch it"
        ),
        _ => format!(
            "h7-server is another version ({message}). Run `h7 update`, then `h7 stop`, and open \
             H7 again. Without `h7` in a terminal, close all H7 windows, end the h7-server \
             process and open H7 again"
        ),
    }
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
        } => OpenError::new(Kind::ProtocolMismatch, other_version(&message)),
        ServerError::TimedOut => OpenError::failed(format!(
            "h7-server at {at} did not answer hello within {} s: it may be stuck. \
             Run `h7 stop`; if that hangs too, end the h7-server process",
            HANDSHAKE.as_secs()
        )),
        other => OpenError::failed(format!("h7-server at {at} refused the hello: {other}")),
    }
}

/// The open links, by number, and what they share: the system's dialogs
/// and the folders picked in them.
pub struct Links {
    open: Mutex<Open>,
    dialogs: Arc<dyn Dialogs>,
    picked: Arc<Picked>,
    /// Held while a system dialog is up: one at a time, and fewer after
    /// each no, so a page gone wrong cannot bury the user in them.
    dialog: Arc<tokio::sync::Mutex<Noes>>,
    /// Held while files are listed: one walk at a time.
    listing: Arc<tokio::sync::Mutex<()>>,
}

/// The user's noes in a row, to the dialogs of every link.
#[derive(Default)]
struct Noes {
    count: u32,
    last: Option<Instant>,
}

impl Noes {
    fn answered(&mut self, yes: bool, now: Instant) {
        if yes || self.since(now).is_none_or(|since| since >= FORGOTTEN) {
            *self = Noes::default();
        }
        if !yes {
            self.count += 1;
            self.last = Some(now);
        }
    }

    fn since(&self, now: Instant) -> Option<Duration> {
        self.last.map(|last| now.saturating_duration_since(last))
    }

    /// Whether the next dialog may come up. After a single no it may: the
    /// user may have clicked wrong, and asks again at once.
    fn over(&self, now: Instant) -> bool {
        let pause = match self.count {
            0 | 1 => Duration::ZERO,
            n => (PAUSE * 2_u32.saturating_pow((n - 2).min(5))).min(LONGEST_PAUSE),
        };
        self.since(now).is_none_or(|since| since >= pause)
    }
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
    requests: mpsc::Sender<Queued>,
    /// What is left of [`QUEUE_BYTES`].
    room: Arc<Semaphore>,
    page: Arc<dyn Page>,
    gate: Arc<Mutex<Gate>>,
    /// For the task that waits for a dialog: `link_send` runs outside it.
    runtime: Handle,
}

/// A request on its way to the server.
struct Queued {
    value: Value,
    /// Its bytes, given back once it is written.
    _room: OwnedSemaphorePermit,
}

/// A request that waits for the user's yes to `question`.
struct Held {
    request: Request,
    question: Question,
    reach: Reach,
}

fn lock(gate: &Mutex<Gate>) -> MutexGuard<'_, Gate> {
    gate.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Link {
    /// Takes the page's `line`: queues or refuses it, or returns it with
    /// the question the user must say yes to first.
    fn take(&self, line: Line, reach: Reach) -> Option<Held> {
        let mut gate = lock(&self.gate);
        match gate.judge(line, reach, Instant::now()) {
            Verdict::Pass(request) => self.queue(&mut gate, request),
            Verdict::Refuse { id, code, why } => self.refuse(id, code, why),
            Verdict::Confirm { request, question } => {
                gate.sent(&request);
                return Some(Held {
                    request,
                    question,
                    reach,
                });
            }
        }
        None
    }

    // The gate is held meanwhile: the answer must not come before it knows
    // of the request. A link that has ended takes nothing.
    fn queue(&self, gate: &mut Gate, request: Request) {
        gate.sent(&request);
        let Request {
            id, value, size, ..
        } = request;
        // The gate lets nothing near 4 GiB pass.
        let size = u32::try_from(size).unwrap_or(u32::MAX);
        let queued = match self.room.clone().try_acquire_many_owned(size) {
            Ok(_room) => self.requests.try_send(Queued { value, _room }),
            Err(_) => {
                gate.forget(id);
                let why = "the requests waiting for h7-server are too large already";
                return self.refuse(Some(id), ErrorCode::Overloaded, why.into());
            }
        };
        if let Err(mpsc::error::TrySendError::Full(_)) = queued {
            gate.forget(id);
            let why = format!("{QUEUE} requests wait for h7-server already");
            self.refuse(Some(id), ErrorCode::Overloaded, why);
        }
    }

    /// What became of a request that waited for the user. A yes is checked
    /// again: the thread may be gone, or the ask answered elsewhere.
    fn answered(&self, held: Held, answer: Result<(), (ErrorCode, String)>) {
        let Held {
            request,
            question,
            reach,
        } = held;
        let mut gate = lock(&self.gate);
        let answer =
            answer.and_then(|()| gate.confirmed(&request, &question, reach, Instant::now()));
        match answer {
            Ok(()) => self.queue(&mut gate, request),
            Err((code, why)) => {
                gate.forget(request.id);
                self.refuse(Some(request.id), code, why);
            }
        }
    }

    /// Answers a request as the server would.
    fn refuse(&self, id: Option<u64>, code: ErrorCode, message: String) {
        let refusal = ServerMessage::Error {
            id,
            code,
            message,
            retry: code == ErrorCode::Overloaded,
            after_ms: None,
            details: None,
        };
        self.page
            .send(to_json(&ToPage::Message { message: &refusal }));
    }
}

impl Links {
    pub fn new(dialogs: Arc<dyn Dialogs>) -> Links {
        Links {
            open: Mutex::default(),
            dialogs,
            picked: Arc::default(),
            dialog: Arc::default(),
            listing: Arc::default(),
        }
    }

    fn open(&self) -> MutexGuard<'_, Open> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The folders a new thread may use besides the known ones.
    pub fn picked(&self) -> &Picked {
        &self.picked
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
        let gate = Arc::new(Mutex::new(Gate::new(self.picked.clone())));
        let id = {
            let mut open = self.open();
            if open.page_load != page_load {
                return None;
            }
            open.last += 1;
            let id = open.last;
            let link = Link {
                requests,
                room: Arc::new(Semaphore::new(QUEUE_BYTES)),
                page: page.clone(),
                gate: gate.clone(),
                runtime: Handle::current(),
            };
            open.links.insert(id, link);
            id
        };
        let links = self.clone();
        tokio::spawn(async move {
            let end = run(client, queue, &*page, &gate).await;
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

    /// The right to show a dialog, or why there is none now.
    fn dialog(&self) -> Result<OwnedMutexGuard<Noes>, String> {
        let Ok(noes) = self.dialog.clone().try_lock_owned() else {
            return Err("another dialog waits for an answer already".into());
        };
        if !noes.over(Instant::now()) {
            return Err("too many dialogs were declined: wait a moment".into());
        }
        Ok(noes)
    }

    /// Queues the page's `line` for the server. One the link's gate does
    /// not pass is answered with an error instead; one that needs the
    /// user's yes waits for it, while others go on. A link that has ended
    /// takes nothing: its `closed` says so.
    pub fn send(self: &Arc<Self>, link: u32, line: &str, reach: Reach) {
        let line = Line::read(line);
        let (held, runtime) = {
            let open = self.open();
            let Some(link) = open.links.get(&link) else {
                return;
            };
            let Some(held) = link.take(line, reach) else {
                return;
            };
            (held, link.runtime.clone())
        };
        let mut noes = match self.dialog() {
            Ok(noes) => noes,
            Err(why) => return self.answered(link, held, Err((ErrorCode::Busy, why))),
        };
        let answer = self.dialogs.confirm(held.question.clone());
        let links = self.clone();
        runtime.spawn(async move {
            // The box stays up if the link ends: only its answer frees the
            // next one, and then no link is there to take it.
            let answer = match answer.await.unwrap_or(Answer::No) {
                Answer::Yes(after) if after >= GUARD => Ok(()),
                // A page gone wrong can time the box to come up under a
                // click meant for the page.
                Answer::Yes(_) => Err("answered less than a second after it came up: ask again"),
                Answer::No => Err("declined in the system's dialog"),
            };
            noes.answered(answer.is_ok(), Instant::now());
            drop(noes);
            let answer = answer.map_err(|why| (ErrorCode::Forbidden, why.into()));
            links.answered(link, held, answer);
        });
    }

    fn answered(&self, link: u32, held: Held, answer: Result<(), (ErrorCode, String)>) {
        if let Some(link) = self.open().links.get(&link) {
            link.answered(held, answer);
        }
    }

    /// Lets the user pick a folder a new thread may then use, on every
    /// link. None if they cancel.
    pub async fn pick_folder(&self) -> Result<Option<String>, String> {
        let mut noes = self.dialog()?;
        let picked = self.dialogs.pick_folder().await.ok().flatten();
        noes.answered(picked.is_some(), Instant::now());
        drop(noes);
        let Some(folder) = picked else {
            return Ok(None);
        };
        // The protocol's folders are text: one that is not has no name in it.
        let folder = (folder.into_os_string().into_string())
            .map_err(|name| format!("{} has a name that is not Unicode", name.display()))?;
        self.picked.add(folder.clone());
        Ok(Some(folder))
    }

    /// The names of the files below `folder`, which must be one that a new
    /// thread may use: picked, or known to a link that is open.
    pub async fn list_files(&self, folder: String) -> Result<Listed, String> {
        self.list_with(folder, files::list).await
    }

    /// `list_files` with the walk given, so a test can have one that is stuck.
    async fn list_with(
        &self,
        folder: String,
        walk: impl FnOnce(&Path) -> Result<Listed, String> + Send + 'static,
    ) -> Result<Listed, String> {
        let known = self.picked.has(&folder)
            || (self.open().links.values()).any(|link| lock(&link.gate).knows_folder(&folder));
        if !known {
            return Err(UNKNOWN_FOLDER.into());
        }
        let Ok(alone) = self.listing.clone().try_lock_owned() else {
            return Err("busy: another list of files is being made".into());
        };
        let walk = tokio::task::spawn_blocking(move || {
            // Until the walk ends, not until the page stops waiting: one
            // that is stuck is not joined by others.
            let _alone = alone;
            walk(Path::new(&folder))
        });
        match tokio::time::timeout(FILES, walk).await {
            Ok(listed) => listed.map_err(|e| e.to_string())?,
            Err(_) => Err("that folder takes too long to read".into()),
        }
    }

    /// Opens a web or mail address outside the app.
    pub fn open_link(&self, url: &str) -> Result<(), String> {
        self.dialogs.open_link(url)
    }

    /// `link` is window `conn` to the server, as its `hello_ok` said.
    pub fn is_window(&self, link: u32, conn: Option<u64>) {
        if let Some(link) = self.open().links.get(&link) {
            lock(&link.gate).is_window(conn);
        }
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
    /// Hands `message` on, once the gate has heard it; false once the page
    /// is gone.
    fn send(&mut self, page: &dyn Page, gate: &Mutex<Gate>, message: &Value) -> bool {
        lock(gate).heard(message, Instant::now());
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

async fn run(
    mut client: Client,
    mut queue: mpsc::Receiver<Queued>,
    page: &dyn Page,
    gate: &Mutex<Gate>,
) -> End {
    let mut unread = Unread::default();
    loop {
        let behind = unread.waiting.is_some();
        // Only waits are raced here, each safe to drop part-way. Writes
        // run to their end below: half a line would break the stream.
        tokio::select! {
            request = queue.recv() => {
                let Some(request) = request else { return End::Page };
                if let Err(e) = client.send(&request.value).await {
                    // It may have said why before it closed: `server_stopping`.
                    if matches!(e, ServerError::Io(_)) {
                        while let Ok(message) = client.next_value_within(LAST_WORDS).await {
                            if !unread.send(page, gate, &message) {
                                return End::Page;
                            }
                        }
                    }
                    return lost(e);
                }
            }
            message = client.next_value_within(READ), if !behind => match message {
                Ok(message) => {
                    if !unread.send(page, gate, &message) {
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
