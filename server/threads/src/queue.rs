//! A thread's send queue (0.5's `h7-core` queue, on the 0.6 log): a
//! message a person sends while a turn runs waits here, and the thread
//! sends one per turn's end, first first. Each change is logged whole as
//! `thread.queue`, which the thread's state folds and the deriver shows as
//! the Thread node's `queued` and `queue_paused`.
//!
//! - Items are `q1`, `q2`, ...: an id is never given twice in a thread.
//! - `rev` starts at 1 and each edit raises it. Every change names the rev
//!   the caller saw, so a window cannot change a message another window
//!   changed since (`h7/thread_queue_changed`).
//! - Paused, a turn's end sends nothing: after an interrupt, a failed turn
//!   or a restart, so a queue does not run on by itself. `send_now` or a
//!   new message goes on.
//! - Held, a message goes only by `send_now`: it was written for an
//!   account the thread did not move to (`route.rs`), and nothing else may
//!   send it to the one the thread is on. A queue of held ones is paused.

use h7_backend_contract::{Image, TurnStatus};
use h7_kernel::{ActorFault, Ctx, Hash, MsgId};
use h7_services_api::pb;
use h7_store::blob::BlobSpace;
use prost::Message;
use serde::{Deserialize, Serialize};

use crate::ThreadError;
use crate::actor::ThreadActor;
use crate::hooks::Sending;
use crate::kinds::thread as tk;
use crate::msg::Say;

/// The code of a send refused because the queue is full (`thread.toml`).
pub const QUEUE_FULL: &str = h7_errors::codes::THREAD_QUEUE_FULL.as_str();

/// The most messages a thread's queue holds.
pub const MAX_QUEUED: usize = 50;

/// An image of a queued message, stored as a blob.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedImage {
    pub hash: Vec<u8>,
    pub media_type: String,
}

/// One queued message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Queued {
    pub id: String,
    pub rev: u64,
    pub text: String,
    pub images: Vec<QueuedImage>,
    /// Only [`Queue::send_now`] sends it.
    #[serde(default)]
    pub held: bool,
}

/// Why a queue change was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueueRefusal {
    /// The message was sent or withdrawn, or `rev` is not its rev.
    Changed,
    /// The queue holds [`MAX_QUEUED`] messages.
    Full,
}

/// The queued messages, first to go first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Queue {
    items: Vec<Queued>,
    paused: bool,
    /// The number the next item's id gets (`q<next>`); 0 reads as 1.
    next: u64,
}

impl Queue {
    /// The queue a `thread.queue` record holds.
    pub fn from_event(e: &pb::thread::QueueEvent) -> Queue {
        let items: Vec<Queued> = e
            .items
            .iter()
            .map(|i| Queued {
                id: i.id.clone(),
                rev: i.rev.max(1),
                text: i.text.clone(),
                images: i
                    .hashes
                    .iter()
                    .zip(
                        i.media_types
                            .iter()
                            .chain(std::iter::repeat(&String::new())),
                    )
                    .map(|(hash, media_type)| QueuedImage {
                        hash: hash.clone(),
                        media_type: media_type.clone(),
                    })
                    .collect(),
                held: i.held.unwrap_or(false),
            })
            .collect();
        // Never give an id again that a listed item has.
        let past = items
            .iter()
            .filter_map(|i| i.id.strip_prefix('q')?.parse::<u64>().ok())
            .max()
            .map_or(1, |n| n.saturating_add(1));
        Queue {
            items,
            paused: e.paused.unwrap_or(false),
            next: e.next.unwrap_or(1).max(past),
        }
    }

    /// The `thread.queue` record of this queue.
    pub fn to_event(&self) -> pb::thread::QueueEvent {
        pb::thread::QueueEvent {
            items: self
                .items
                .iter()
                .map(|i| pb::thread::QueueItem {
                    id: i.id.clone(),
                    rev: i.rev,
                    text: i.text.clone(),
                    hashes: i.images.iter().map(|m| m.hash.clone()).collect(),
                    media_types: i.images.iter().map(|m| m.media_type.clone()).collect(),
                    held: i.held.then_some(true),
                })
                .collect(),
            paused: Some(self.paused),
            next: Some(self.next.max(1)),
        }
    }

    /// The items, first to go first.
    pub fn items(&self) -> &[Queued] {
        &self.items
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether a turn's end leaves the queue waiting.
    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// A turn's end sends nothing until [`Queue::resume`]; an empty queue
    /// does not pause.
    pub fn pause(&mut self) {
        self.paused = !self.items.is_empty();
    }

    pub fn resume(&mut self) {
        self.paused = self.all_held();
    }

    /// Holds every message there is, and pauses. A call that saw one
    /// before is late: it meant the other account.
    pub fn hold_all(&mut self) {
        for item in &mut self.items {
            item.held = true;
            item.rev = item.rev.saturating_add(1);
        }
        self.pause();
    }

    /// Nothing here goes by itself.
    fn all_held(&self) -> bool {
        !self.items.is_empty() && self.items.iter().all(|i| i.held)
    }

    /// Adds a message at the end and goes on sending: the item's id.
    pub fn push(&mut self, text: String, images: Vec<QueuedImage>) -> Result<String, QueueRefusal> {
        if self.items.len() >= MAX_QUEUED {
            return Err(QueueRefusal::Full);
        }
        let n = self.next.max(1);
        self.next = n.saturating_add(1);
        let id = format!("q{n}");
        self.items.push(Queued {
            id: id.clone(),
            rev: 1,
            text,
            images,
            held: false,
        });
        self.paused = false;
        Ok(id)
    }

    /// Where item `id` is, if it is still there at `rev`.
    fn at(&self, id: &str, rev: u64) -> Result<usize, QueueRefusal> {
        self.items
            .iter()
            .position(|i| i.id == id && i.rev == rev)
            .ok_or(QueueRefusal::Changed)
    }

    /// Changes item `id`'s text: its new rev.
    pub fn edit(&mut self, id: &str, rev: u64, text: String) -> Result<u64, QueueRefusal> {
        let at = self.at(id, rev)?;
        let item = &mut self.items[at];
        item.text = text;
        item.rev = item.rev.saturating_add(1);
        Ok(item.rev)
    }

    /// Takes item `id` out; it is not sent.
    pub fn withdraw(&mut self, id: &str, rev: u64) -> Result<Queued, QueueRefusal> {
        let at = self.at(id, rev)?;
        let item = self.items.remove(at);
        self.paused = !self.items.is_empty() && (self.paused || self.all_held());
        Ok(item)
    }

    /// Moves item `id` to place `to` (0 is first; past the end is last).
    pub fn move_to(&mut self, id: &str, rev: u64, to: usize) -> Result<(), QueueRefusal> {
        let at = self.at(id, rev)?;
        let item = self.items.remove(at);
        let to = to.min(self.items.len());
        self.items.insert(to, item);
        Ok(())
    }

    /// Puts item `id` first and goes on sending: the thread sends it now
    /// when no turn runs, else at this turn's end.
    pub fn send_now(&mut self, id: &str, rev: u64) -> Result<(), QueueRefusal> {
        self.move_to(id, rev, 0)?;
        self.items[0].held = false;
        self.paused = false;
        Ok(())
    }

    /// The next item to send at a turn's end: the first that is not held,
    /// unless paused.
    pub fn take_next(&mut self) -> Option<Queued> {
        if self.paused {
            return None;
        }
        let at = self.items.iter().position(|i| !i.held)?;
        let item = self.items.remove(at);
        self.paused = self.all_held();
        Some(item)
    }

    /// Puts an item that could not be sent back first, and pauses.
    pub fn put_back(&mut self, item: Queued) {
        self.items.insert(0, item);
        self.paused = true;
    }
}

impl ThreadActor {
    /// Logs `queue` as the thread's queue, when it changed.
    pub(crate) async fn log_queue(&mut self, ctx: &Ctx, queue: Queue) -> Result<(), ActorFault> {
        if queue == self.state.queue {
            return Ok(());
        }
        self.append(ctx, tk::QUEUE, queue.to_event().encode_to_vec())
            .await
    }

    fn blob_error(&self, e: impl std::error::Error + Send + Sync + 'static) -> ThreadError {
        ThreadError::State {
            addr: self.me.clone(),
            source: ThreadError::source_of(e),
        }
    }

    fn blob_space(&self) -> BlobSpace {
        let cwd = self
            .state
            .created
            .as_ref()
            .map(|c| c.cwd.clone())
            .unwrap_or_default();
        BlobSpace::Imported(cwd)
    }

    /// Queues a message behind the running turn: its images go to blobs
    /// and the queue is logged. The item's id, or the refusal to answer
    /// with (a full queue, a blob that cannot be kept).
    pub(crate) async fn hold(
        &mut self,
        ctx: &Ctx,
        say: Say,
    ) -> Result<Result<String, ThreadError>, ActorFault> {
        let mut images = Vec::with_capacity(say.images.len());
        if !say.images.is_empty() {
            let blobs = match self.deps.store.blobs(&self.blob_space()) {
                Ok(b) => b,
                Err(e) => return Ok(Err(self.blob_error(e))),
            };
            for img in &say.images {
                match blobs.put(img.data.as_bytes()) {
                    Ok(hash) => images.push(QueuedImage {
                        hash: hash.0.to_vec(),
                        media_type: img.media_type.clone(),
                    }),
                    Err(e) => return Ok(Err(self.blob_error(e))),
                }
            }
        }
        let mut queue = self.state.queue.clone();
        let Ok(id) = queue.push(say.text, images) else {
            return Ok(Err(ThreadError::QueueFull {
                addr: self.me.clone(),
            }));
        };
        self.log_queue(ctx, queue).await?;
        Ok(Ok(id))
    }

    /// The message of a queued item, its images read back from blobs.
    fn unqueue(&self, item: &Queued) -> Result<Say, ThreadError> {
        let mut images = Vec::with_capacity(item.images.len());
        if !item.images.is_empty() {
            let blobs = self
                .deps
                .store
                .blobs(&self.blob_space())
                .map_err(|e| self.blob_error(e))?;
            for img in &item.images {
                let hash = <[u8; 32]>::try_from(img.hash.as_slice()).map(Hash);
                let data = match hash.map(|h| blobs.get(&h)) {
                    Ok(Ok(Some(bytes))) => String::from_utf8(bytes).ok(),
                    Ok(Err(e)) => return Err(self.blob_error(e)),
                    _ => None,
                };
                let Some(data) = data else {
                    return Err(ThreadError::BadMessage {
                        addr: self.me.clone(),
                        what: "a queued image is no longer stored",
                    });
                };
                images.push(Image {
                    media_type: img.media_type.clone(),
                    data,
                });
            }
        }
        Ok(Say {
            text: item.text.clone(),
            images,
        })
    }

    /// Sends the queue's next message, if it is not paused: the log says
    /// it left the queue before the CLI gets it. One that cannot go, or
    /// that a plugin holds back (`prompt.before_send`), is put back
    /// first, and the queue pauses.
    pub(crate) async fn send_next(
        &mut self,
        ctx: &Ctx,
        cause: MsgId,
    ) -> Result<Result<(), ThreadError>, ActorFault> {
        let mut queue = self.state.queue.clone();
        let Some(item) = queue.take_next() else {
            return Ok(Ok(()));
        };
        let say = match self.unqueue(&item) {
            Ok(say) => say,
            Err(e) => {
                self.notice(e.code(), e.to_string());
                queue.put_back(item);
                self.log_queue(ctx, queue).await?;
                return Ok(Err(e));
            }
        };
        let origin = pb::thread::SendOrigin::Queue;
        let (say, taint, chips) = match self.before_send(ctx, say, origin).await? {
            Sending::Go(say, taint, chips) => (say, taint, chips),
            Sending::Held(_) => {
                queue.put_back(item);
                self.log_queue(ctx, queue).await?;
                return Ok(Ok(()));
            }
        };
        self.log_queue(ctx, queue.clone()).await?;
        let sent = self.send_say(ctx, say, cause, origin, taint).await?;
        if let Err(e) = &sent {
            self.notice(e.code(), e.to_string());
            self.chips_unsent(ctx, &chips).await?;
            queue.put_back(item);
            self.log_queue(ctx, queue).await?;
        }
        Ok(sent)
    }

    /// The main turn ended: a failed or stopped turn pauses the queue,
    /// any other sends its next message. While a route waits, the queue
    /// waits for it (`route.rs`). With nothing queued, `turn.on_stop`
    /// may keep the agent going (`hooks.rs`): a message the person
    /// queued always goes first.
    pub(crate) async fn turn_ended(
        &mut self,
        ctx: &Ctx,
        status: TurnStatus,
    ) -> Result<(), ActorFault> {
        if status != TurnStatus::Completed {
            return self.pause_queue(ctx).await;
        }
        if self.asked {
            return Ok(());
        }
        if self.state.pending_route.is_some() {
            self.held = true;
            return Ok(());
        }
        if self.state.queue.is_empty() {
            return self.on_stop(ctx).await;
        }
        self.send_next(ctx, MsgId::generate()).await.map(|_| ())
    }

    /// Pauses the queue (an interrupt, a restart): nothing more goes by
    /// itself.
    pub(crate) async fn pause_queue(&mut self, ctx: &Ctx) -> Result<(), ActorFault> {
        let mut queue = self.state.queue.clone();
        queue.pause();
        self.log_queue(ctx, queue).await
    }
}
