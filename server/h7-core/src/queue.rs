//! A thread's queue: the messages sent while a turn ran, each waiting to
//! be its own turn. It lives in the server, so every window sees and
//! edits the same one, and the server keeps it across a restart.
//!
//! Each item has an id, unique in its thread for good (a restart keeps
//! the ids, and new ones go on after them), and a `rev` that goes up with
//! each edit. A change names the rev it was made against: one made
//! against an older rev (another window edited it meanwhile) is refused.
//!
//! A queue can be paused: no turn's end sends its next message. It is
//! paused when it comes back after a restart, when the user stops a
//! turn (Esc means stop), when a turn fails, when Claude stopped, and
//! when a queued message could not be sent; "send now" on an item goes
//! on. A message queued while it is paused goes ahead of the items that
//! wait, and is sent when the running turn ends: only those wait. A
//! queue with nothing waiting is never paused.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::{fmt, io};

use h7_backend::Image;

/// One queued message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// `q1`, `q2`, ...: unique in the thread.
    pub id: String,
    /// Starts at 1; each edit raises it.
    pub rev: u64,
    pub text: String,
    pub images: Vec<Image>,
    /// The `send_id` it was sent with, if any: its receipt follows it (an
    /// edit or a move keeps it, a restart too).
    pub send_id: Option<String>,
}

/// Why a change to a queued message was refused, or why it did not go.
#[derive(Debug)]
pub enum QueueError {
    /// It was sent or withdrawn already (or never was).
    Gone(String),
    /// Another window changed it since: the rev named is not its rev.
    Changed(String),
    /// "Send now" could not send it: it waits first in line again.
    Unsent(io::Error),
    /// The text and images take more than [`MAX_ITEM`].
    TooLarge(String),
    /// The server is stopping: it keeps the queue as it is.
    Held,
}

impl fmt::Display for QueueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            QueueError::Gone(why) | QueueError::Changed(why) | QueueError::TooLarge(why) => {
                f.write_str(why)
            }
            QueueError::Unsent(e) => write!(f, "{e}"),
            QueueError::Held => f.write_str("the server is stopping: the queue stays as it is"),
        }
    }
}

impl std::error::Error for QueueError {}

/// Ids and revs stay below this: a restored queue gives anew those
/// past it ([`Queue::restore`]), so counting up never overflows.
const MOST: u64 = u64::MAX / 2;

/// The most messages a thread's queue holds: each is listed in the
/// thread's record, which goes to every client in one line.
pub const MAX_QUEUED: usize = 64;

/// The most a queued message's text (as a JSON string) and images take,
/// in bytes: a window reads it whole with one `get`, whose reply must fit
/// in a protocol line (16 MiB), with room for the rest of the reply.
pub const MAX_ITEM: usize = 16 * 1024 * 1024 - 64 * 1024;

/// What `text` (as a JSON string) and `images` take (see [`MAX_ITEM`]).
pub fn size(text: &str, images: &[Image]) -> usize {
    let text: usize = (text.chars())
        .map(|c| match c {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
            c if (c as u32) < 0x20 => 6,
            c => c.len_utf8(),
        })
        .sum();
    let images: usize = images.iter().map(|image| image.data.len()).sum();
    (text + 2).saturating_add(images)
}

/// [`QueueError::TooLarge`] if `text` and `images` take more than
/// [`MAX_ITEM`].
pub fn fits(text: &str, images: &[Image]) -> Result<(), QueueError> {
    match size(text, images) > MAX_ITEM {
        true => Err(QueueError::TooLarge(format!(
            "the message is too long to queue (over {} MiB with its images)",
            MAX_ITEM / (1024 * 1024)
        ))),
        false => Ok(()),
    }
}

/// The queued messages, first to go first. Items are shared: a snapshot
/// of the queue copies no text or image.
#[derive(Debug, Clone, Default)]
pub struct Queue {
    items: VecDeque<Arc<Item>>,
    /// The number the next item's id gets.
    next: u64,
    /// No turn's end sends the next item (see the module's docs).
    paused: bool,
    /// The items queued while it was paused: they go all the same.
    going: HashSet<String>,
}

impl Queue {
    /// A queue holding `items` again, as they were kept: their ids and
    /// revs stay, and new items get ids from `next` on, and after theirs
    /// (an id once given, even to an item sent since, is not given again).
    /// It comes back paused: nothing is sent until asked for. Numbers
    /// no queue reaches (a file edited by hand) are not kept: such an id
    /// is given anew, such a rev starts at 1 again, and `next` past
    /// [`MOST`] counts from the ids; an id given twice is given anew the
    /// second time, and items past [`MAX_QUEUED`] are not kept. Items
    /// given shared stay shared (no text is copied) unless one is mended.
    pub fn restore<I: Into<Arc<Item>>>(items: Vec<I>, next: u64) -> Queue {
        let items: Vec<Arc<Item>> = (items.into_iter())
            .take(MAX_QUEUED)
            .map(Into::into)
            .collect();
        let reached = |id: &str| number(id).is_none_or(|n| n < MOST);
        let after = (items.iter())
            .filter_map(|item| number(&item.id))
            .filter(|n| *n < MOST)
            .max()
            .map_or(1, |n| n + 1);
        let mut queue = Queue {
            paused: !items.is_empty(),
            items: VecDeque::new(),
            next: after.max(if next < MOST { next } else { 0 }),
            going: HashSet::new(),
        };
        let mut seen = HashSet::new();
        for mut item in items {
            if !reached(&item.id) || !seen.insert(item.id.clone()) {
                Arc::make_mut(&mut item).id = format!("q{}", queue.next);
                queue.next += 1;
            }
            if item.rev >= MOST {
                Arc::make_mut(&mut item).rev = 1;
            }
            queue.items.push_back(item);
        }
        queue
    }

    /// Whether it holds [`MAX_QUEUED`] messages: no more are taken.
    pub fn is_full(&self) -> bool {
        self.items.len() >= MAX_QUEUED
    }

    /// Whether a turn's end leaves the next item waiting.
    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Stops sending at each turn's end, if anything waits: every item
    /// waits, those queued while it was paused too.
    pub fn pause(&mut self) {
        self.going.clear();
        self.paused = !self.items.is_empty();
    }

    /// Pauses (see [`Queue::pause`]), but item `id`, if still queued,
    /// goes all the same, first in line: whether it is.
    pub fn pause_but(&mut self, id: &str) -> bool {
        self.pause();
        let Some(at) = self.items.iter().position(|item| item.id == id) else {
            return false;
        };
        let item = self.items.remove(at).unwrap_or_else(|| unreachable!());
        self.going.insert(item.id.clone());
        self.items.push_front(item);
        self.settle();
        true
    }

    /// Sends again at each turn's end.
    pub fn resume(&mut self) {
        self.going.clear();
        self.paused = false;
    }

    /// Adds a message at the end: the item made. While paused, it goes
    /// ahead of the items that wait, and is sent all the same.
    pub fn push(&mut self, text: &str, images: &[Image]) -> Arc<Item> {
        self.push_sent(text, images, None)
    }

    /// [`Queue::push`] for a message sent with `send_id`: the item keeps it.
    pub fn push_sent(&mut self, text: &str, images: &[Image], send_id: Option<&str>) -> Arc<Item> {
        let n = self.next.max(1);
        self.next = n + 1;
        let item = Arc::new(Item {
            id: format!("q{n}"),
            rev: 1,
            text: text.into(),
            images: images.to_vec(),
            send_id: send_id.map(str::to_string),
        });
        let at = match self.paused {
            true => (self.items.iter())
                .position(|item| !self.going.contains(&item.id))
                .unwrap_or(self.items.len()),
            false => self.items.len(),
        };
        if self.paused {
            self.going.insert(item.id.clone());
        }
        self.items.insert(at, Arc::clone(&item));
        item
    }

    /// Takes the next item to send at a turn's end: the first, or while
    /// paused the first queued since (none if all wait).
    pub fn take_next(&mut self) -> Option<Arc<Item>> {
        let at = match self.paused {
            true => (self.items.iter()).position(|item| self.going.contains(&item.id))?,
            false => 0,
        };
        let item = self.items.remove(at)?;
        self.going.remove(&item.id);
        self.settle();
        Some(item)
    }

    /// Puts an item taken from the queue back first in line (while
    /// paused with items that go, it goes with them: listed first, it is
    /// sent first).
    pub fn put_front(&mut self, item: Arc<Item>) {
        if self.paused && !self.going.is_empty() {
            self.going.insert(item.id.clone());
        }
        self.items.push_front(item);
    }

    /// The items, first to go first.
    pub fn items(&self) -> Vec<Arc<Item>> {
        self.items.iter().cloned().collect()
    }

    /// Whether item `id` is first in line.
    pub fn is_first(&self, id: &str) -> bool {
        self.items.front().is_some_and(|item| item.id == id)
    }

    /// Whether item `id` waits here.
    pub fn contains(&self, id: &str) -> bool {
        self.items.iter().any(|item| item.id == id)
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.settle();
    }

    /// Whether item `id` was queued while paused, and goes all the same.
    pub fn is_going(&self, id: &str) -> bool {
        self.going.contains(id)
    }

    /// Whether item `id` waits for a "send now": the queue is paused and
    /// it was not queued since.
    pub fn waits(&self, id: &str) -> bool {
        self.paused && !self.going.contains(id)
    }

    /// The number the next item's id gets: kept, so a restart does not
    /// give an id again.
    pub fn next(&self) -> u64 {
        self.next.max(1)
    }

    /// Changes item `id`'s text (its images stay): its rev goes up. One
    /// that would take more than [`MAX_ITEM`] is refused.
    pub fn edit(&mut self, id: &str, rev: u64, text: &str) -> Result<Arc<Item>, QueueError> {
        let at = self.find(id, rev)?;
        fits(text, &self.items[at].images)?;
        let mut item = Item::clone(&self.items[at]);
        item.text = text.into();
        item.rev += 1;
        let item = Arc::new(item);
        self.items[at] = Arc::clone(&item);
        Ok(item)
    }

    /// Removes item `id`: it is not sent.
    pub fn withdraw(&mut self, id: &str, rev: u64) -> Result<Arc<Item>, QueueError> {
        let at = self.find(id, rev)?;
        let item = self.items.remove(at).unwrap_or_else(|| unreachable!());
        self.going.remove(&item.id);
        self.settle();
        Ok(item)
    }

    /// Takes item `id` out, whatever its rev: the agent has it.
    pub fn take(&mut self, id: &str) -> Option<Arc<Item>> {
        let at = self.items.iter().position(|item| item.id == id)?;
        let item = self.items.remove(at)?;
        self.going.remove(&item.id);
        self.settle();
        Some(item)
    }

    /// Whether a message sent with `send_id` waits here.
    pub fn has_send(&self, send_id: &str) -> bool {
        (self.items.iter()).any(|item| item.send_id.as_deref() == Some(send_id))
    }

    /// Item `id` whole, if `rev` is still its rev.
    pub fn get(&self, id: &str, rev: u64) -> Result<Arc<Item>, QueueError> {
        let at = self.find(id, rev)?;
        Ok(Arc::clone(&self.items[at]))
    }

    /// Moves item `id` to place `to` (0 goes first; past the end goes
    /// last). While paused, the items that go stay a block at the front,
    /// so the order listed is the order sent: one moved in among them
    /// goes too, and one moved behind an item that waits waits too.
    pub fn move_to(&mut self, id: &str, rev: u64, to: usize) -> Result<(), QueueError> {
        let at = self.find(id, rev)?;
        let item = self.items.remove(at).unwrap_or_else(|| unreachable!());
        let to = to.min(self.items.len());
        if self.paused {
            // The block's end, without the item moved.
            let block = (self.items.iter())
                .take_while(|item| self.going.contains(&item.id))
                .count();
            match self.going.contains(&item.id) {
                true if to > block => {
                    self.going.remove(&item.id);
                }
                false if to < block => {
                    self.going.insert(item.id.clone());
                }
                _ => {}
            }
        }
        self.items.insert(to, item);
        self.settle();
        Ok(())
    }

    /// A queue with nothing waiting is not paused: the next message
    /// queued goes when its turn comes.
    fn settle(&mut self) {
        if self.items.iter().all(|item| self.going.contains(&item.id)) {
            self.resume();
        }
    }

    /// Where item `id` is, if `rev` is still its rev.
    fn find(&self, id: &str, rev: u64) -> Result<usize, QueueError> {
        let at = (self.items.iter())
            .position(|item| item.id == id)
            .ok_or_else(|| {
                QueueError::Gone(format!("no queued message {id}: it was sent or withdrawn"))
            })?;
        let now = self.items[at].rev;
        if now != rev {
            return Err(QueueError::Changed(format!(
                "queued message {id} changed (rev {now}, not {rev}): look again"
            )));
        }
        Ok(at)
    }
}

/// `7` for `q7`.
fn number(id: &str) -> Option<u64> {
    id.strip_prefix('q')?.parse().ok()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn texts(queue: &Queue) -> Vec<String> {
        queue.items().iter().map(|i| i.text.clone()).collect()
    }

    #[test]
    fn items_get_ids_in_order_and_go_first_in_first_out() {
        let mut queue = Queue::default();
        let a = queue.push("one", &[]);
        let b = queue.push("two", &[]);
        assert_eq!((a.id.as_str(), a.rev), ("q1", 1));
        assert_eq!((b.id.as_str(), b.rev), ("q2", 1));
        assert_eq!(queue.take_next().unwrap().text, "one");
        assert_eq!(texts(&queue), ["two"]);
        // An id is never given twice, even once its item went.
        assert_eq!(queue.push("three", &[]).id, "q3");
    }

    #[test]
    fn an_edit_raises_the_rev_and_keeps_the_images() {
        let mut queue = Queue::default();
        let image = Image {
            media_type: "image/png".into(),
            data: "AAAA".into(),
        };
        let item = queue.push("draft", std::slice::from_ref(&image));
        let edited = queue.edit(&item.id, 1, "final").unwrap();
        assert_eq!((edited.rev, edited.text.as_str()), (2, "final"));
        assert_eq!(edited.images, [image]);
        assert_eq!(texts(&queue), ["final"]);
    }

    #[test]
    fn a_change_against_an_old_rev_is_refused() {
        let mut queue = Queue::default();
        let item = queue.push("draft", &[]);
        queue.edit(&item.id, 1, "from window a").unwrap();
        let stale = queue.edit(&item.id, 1, "from window b").unwrap_err();
        assert!(matches!(stale, QueueError::Changed(_)), "{stale}");
        assert!(matches!(
            queue.withdraw(&item.id, 1),
            Err(QueueError::Changed(_))
        ));
        assert!(matches!(
            queue.move_to(&item.id, 1, 0),
            Err(QueueError::Changed(_))
        ));
        assert_eq!(texts(&queue), ["from window a"]);
    }

    #[test]
    fn a_withdrawn_or_sent_item_is_not_found() {
        let mut queue = Queue::default();
        let a = queue.push("a", &[]);
        let b = queue.push("b", &[]);
        assert_eq!(queue.withdraw(&a.id, 1).unwrap().text, "a");
        assert!(matches!(queue.withdraw(&a.id, 1), Err(QueueError::Gone(_))));
        queue.take_next();
        assert!(matches!(
            queue.edit(&b.id, 1, "x"),
            Err(QueueError::Gone(_))
        ));
        assert!(queue.is_empty());
    }

    #[test]
    fn an_item_moves_to_any_place() {
        let mut queue = Queue::default();
        for text in ["a", "b", "c"] {
            queue.push(text, &[]);
        }
        queue.move_to("q3", 1, 0).unwrap();
        assert_eq!(texts(&queue), ["c", "a", "b"]);
        queue.move_to("q3", 1, 99).unwrap();
        assert_eq!(texts(&queue), ["a", "b", "c"]);
        queue.move_to("q1", 1, 1).unwrap();
        assert_eq!(texts(&queue), ["b", "a", "c"]);
    }

    #[test]
    fn a_restored_queue_keeps_ids_and_revs_and_goes_on_after_them() {
        let kept = vec![
            Item {
                id: "q4".into(),
                rev: 3,
                text: "a".into(),
                images: Vec::new(),
                send_id: None,
            },
            Item {
                id: "q2".into(),
                rev: 1,
                text: "b".into(),
                images: Vec::new(),
                send_id: None,
            },
        ];
        let mut queue = Queue::restore(kept.clone(), 0);
        let items: Vec<Item> = queue.items().iter().map(|i| Item::clone(i)).collect();
        assert_eq!(items, kept);
        assert_eq!(queue.push("c", &[]).id, "q5");
        assert_eq!(queue.next(), 6);
        // Ids given to items sent or withdrawn since are not given again.
        let mut drained = Queue::restore(Vec::<Item>::new(), 9);
        assert_eq!(drained.push("d", &[]).id, "q9");
        let mut later = Queue::restore(kept, 7);
        assert_eq!(later.push("e", &[]).id, "q7");
        // Ids that are not H7's own do not stop it.
        let mut odd = Queue::restore(
            vec![Item {
                id: "x".into(),
                rev: 1,
                text: "x".into(),
                images: Vec::new(),
                send_id: None,
            }],
            0,
        );
        assert_eq!(odd.push("y", &[]).id, "q1");
    }

    // A file with the largest id or rev panicked (debug) or wrapped
    // (release) on the next id or edit.
    #[test]
    fn numbers_no_queue_reaches_are_given_anew_on_restore() {
        let kept = vec![
            Item {
                id: format!("q{}", u64::MAX),
                rev: u64::MAX,
                text: "a".into(),
                images: Vec::new(),
                send_id: None,
            },
            Item {
                id: "q3".into(),
                rev: 2,
                text: "b".into(),
                images: Vec::new(),
                send_id: None,
            },
        ];
        let mut queue = Queue::restore(kept, u64::MAX);
        let ids: Vec<(String, u64)> = (queue.items().iter())
            .map(|i| (i.id.clone(), i.rev))
            .collect();
        assert_eq!(ids, [("q4".into(), 1), ("q3".into(), 2)]);
        assert_eq!(queue.edit("q4", 1, "c").unwrap().rev, 2);
        assert_eq!(queue.push("d", &[]).id, "q5");
    }

    #[test]
    fn a_restored_queue_is_paused_until_resumed_or_emptied() {
        let item = |id: &str| Item {
            id: id.into(),
            rev: 1,
            text: id.into(),
            images: Vec::new(),
            send_id: None,
        };
        assert!(!Queue::restore(Vec::<Item>::new(), 3).is_paused());
        let mut queue = Queue::restore(vec![item("q1"), item("q2")], 0);
        assert!(queue.is_paused());
        queue.resume();
        assert!(!queue.is_paused());
        queue.pause();
        queue.withdraw("q1", 1).unwrap();
        assert!(queue.is_paused());
        queue.withdraw("q2", 1).unwrap();
        // Emptied, it is not paused: the next message goes in turn.
        assert!(!queue.is_paused());
        queue.pause();
        assert!(!queue.is_paused());
    }

    #[test]
    fn get_returns_the_whole_item_at_its_rev() {
        let mut queue = Queue::default();
        let image = Image {
            media_type: "image/png".into(),
            data: "AAAA".into(),
        };
        let long = "x".repeat(10_000);
        let item = queue.push(&long, std::slice::from_ref(&image));
        let got = queue.get(&item.id, 1).unwrap();
        assert_eq!((got.text.len(), got.images.len()), (10_000, 1));
        queue.edit(&item.id, 1, "short").unwrap();
        assert!(matches!(
            queue.get(&item.id, 1),
            Err(QueueError::Changed(_))
        ));
        assert!(matches!(queue.get("q9", 1), Err(QueueError::Gone(_))));
    }

    fn kept(id: &str, rev: u64) -> Item {
        Item {
            id: id.into(),
            rev,
            text: format!("{id} at {rev}"),
            images: Vec::new(),
            send_id: None,
        }
    }

    // A file edited by hand with an id twice: `find` only ever reached
    // the first, and the second could not be edited or withdrawn.
    #[test]
    fn an_id_kept_twice_is_given_anew_the_second_time() {
        let mut queue = Queue::restore(vec![kept("q2", 1), kept("q2", 3), kept("q1", 1)], 0);
        let ids: Vec<(String, u64)> = (queue.items().iter())
            .map(|i| (i.id.clone(), i.rev))
            .collect();
        assert_eq!(ids, [("q2".into(), 1), ("q3".into(), 3), ("q1".into(), 1)]);
        assert_eq!(queue.withdraw("q3", 3).unwrap().text, "q2 at 3");
        assert_eq!(queue.push("x", &[]).id, "q4");
    }

    // A kept queue was copied whole into the session while the server
    // kept the items it read too: a full one twice in memory.
    #[test]
    fn a_restored_queue_shares_its_items_and_copies_only_one_mended() {
        let shared = vec![
            Arc::new(kept("q1", 1)),
            Arc::new(kept("q1", 2)),
            Arc::new(kept("q3", 1)),
        ];
        let queue = Queue::restore(shared.clone(), 0);
        let items = queue.items();
        assert!(Arc::ptr_eq(&items[0], &shared[0]));
        assert!(Arc::ptr_eq(&items[2], &shared[2]));
        // Given anew: a copy, the one kept unchanged.
        assert_eq!(items[1].id, "q4");
        assert_eq!(shared[1].id, "q1");
    }

    // A file edited by hand could hold any number of items: the record
    // that lists them is sized for MAX_QUEUED.
    #[test]
    fn a_restored_queue_keeps_at_most_max_queued_items() {
        let many: Vec<Item> = (1..=MAX_QUEUED as u64 + 5)
            .map(|n| kept(&format!("q{n}"), 1))
            .collect();
        let queue = Queue::restore(many, 0);
        assert_eq!(queue.len(), MAX_QUEUED);
        assert_eq!(queue.items()[0].id, "q1");
        assert!(queue.is_full());
    }

    // A message queued while a kept queue waited went behind it, and
    // waited with it: nothing sent it.
    #[test]
    fn a_message_queued_while_paused_goes_ahead_and_is_taken_alone() {
        let mut queue = Queue::restore(vec![kept("q1", 1), kept("q2", 1)], 0);
        assert!(queue.take_next().is_none(), "kept items wait");
        let a = queue.push("a", &[]);
        let b = queue.push("b", &[]);
        assert_eq!(texts(&queue), ["a", "b", "q1 at 1", "q2 at 1"]);
        assert!(queue.is_paused());
        assert_eq!(queue.take_next().unwrap().id, a.id);
        assert_eq!(queue.take_next().unwrap().id, b.id);
        assert!(queue.take_next().is_none());
        assert_eq!(texts(&queue), ["q1 at 1", "q2 at 1"]);
        assert!(queue.is_paused());
        // Only queued items left that go: not paused any more.
        queue.push("c", &[]);
        queue.withdraw("q1", 1).unwrap();
        queue.withdraw("q2", 1).unwrap();
        assert!(!queue.is_paused());
        // Paused again (Claude stopped): every item waits.
        queue.push("d", &[]);
        queue.pause();
        assert!(queue.take_next().is_none());
    }

    /// The order a paused queue sends its items in, and what waits.
    fn sent_order(mut queue: Queue) -> (Vec<String>, Vec<String>) {
        let sent = std::iter::from_fn(|| queue.take_next())
            .map(|item| item.text.clone())
            .collect();
        (sent, texts(&queue))
    }

    // While paused, a move did not change what went: a kept item moved
    // to 0 was listed first while another went first, and an item moved
    // behind the kept ones was listed after them but went before them.
    #[test]
    fn a_move_while_paused_keeps_the_order_listed_the_order_sent() {
        // A kept item moved to 0 goes next, ahead of the one queued since.
        let mut queue = Queue::restore(vec![kept("q1", 1)], 0);
        queue.push("q2", &[]);
        queue.move_to("q1", 1, 0).unwrap();
        assert_eq!(texts(&queue), ["q1 at 1", "q2"]);
        assert!(!queue.is_paused(), "nothing waits");
        assert_eq!(
            sent_order(queue),
            (vec!["q1 at 1".into(), "q2".into()], vec![])
        );

        // [c, k1, a, b, k2]: what is listed ahead of the first item that
        // waits goes, in that order.
        let mut queue = Queue::restore(vec![kept("k1", 1), kept("k2", 1)], 0);
        for text in ["a", "b", "c"] {
            queue.push(text, &[]);
        }
        assert_eq!(texts(&queue), ["a", "b", "c", "k1 at 1", "k2 at 1"]);
        let c = queue.items()[2].id.clone();
        queue.move_to(&c, 1, 0).unwrap();
        queue.move_to("k1", 1, 1).unwrap();
        assert_eq!(texts(&queue), ["c", "k1 at 1", "a", "b", "k2 at 1"]);
        assert_eq!(
            sent_order(queue),
            (
                vec!["c".into(), "k1 at 1".into(), "a".into(), "b".into()],
                vec!["k2 at 1".into()]
            )
        );

        // Moved behind the kept items, it waits with them.
        let mut queue = Queue::restore(vec![kept("q1", 1)], 0);
        let a = queue.push("a", &[]);
        queue.push("b", &[]);
        queue.move_to(&a.id, 1, 99).unwrap();
        assert_eq!(
            sent_order(queue),
            (vec!["b".into()], vec!["q1 at 1".into(), "a".into()])
        );
    }

    #[test]
    fn pause_but_lets_one_item_go_first_and_the_others_wait() {
        let mut queue = Queue::default();
        for text in ["a", "b", "c"] {
            queue.push(text, &[]);
        }
        assert!(queue.pause_but("q2"));
        assert!(queue.is_first("q2"));
        assert!(queue.is_paused());
        assert_eq!(
            sent_order(queue),
            (vec!["b".into()], vec!["a".into(), "c".into()])
        );

        // The only item goes: nothing waits, so it is not paused.
        let mut queue = Queue::default();
        queue.push("a", &[]);
        assert!(queue.pause_but("q1"));
        assert!(!queue.is_paused());
        assert_eq!(sent_order(queue), (vec!["a".into()], vec![]));

        // Gone already: it is paused over all the others.
        let mut queue = Queue::default();
        queue.push("a", &[]);
        assert!(!queue.pause_but("q9"));
        assert!(queue.is_paused());
        assert!(queue.take_next().is_none());
    }

    #[test]
    fn an_edit_past_max_item_is_refused() {
        let mut queue = Queue::default();
        let image = Image {
            media_type: "image/png".into(),
            data: "A".repeat(MAX_ITEM - 10),
        };
        let item = queue.push("short", std::slice::from_ref(&image));
        let refused = queue.edit(&item.id, 1, &"x".repeat(20)).unwrap_err();
        assert!(matches!(refused, QueueError::TooLarge(_)), "{refused}");
        queue.edit(&item.id, 1, "ok").unwrap();
        // Escapes count as JSON has them.
        assert_eq!(size("a\"\n\u{1}", &[]), 2 + 1 + 2 + 2 + 6);
        assert!(fits(&"x".repeat(MAX_ITEM - 2), &[]).is_ok());
        assert!(fits(&"x".repeat(MAX_ITEM - 1), &[]).is_err());
    }

    #[test]
    fn a_full_queue_says_so() {
        let mut queue = Queue::default();
        for n in 0..MAX_QUEUED {
            assert!(!queue.is_full(), "{n}");
            queue.push("m", &[]);
        }
        assert!(queue.is_full());
    }
}
