//! A thread's queue: the messages sent while a turn ran, each waiting to
//! be its own turn. It lives in the server, so every window sees and
//! edits the same one, and the server keeps it across a restart.
//!
//! Each item has an id, unique in its thread for good (a restart keeps
//! the ids, and new ones go on after them), and a `rev` that goes up with
//! each edit. A change names the rev it was made against: one made
//! against an older rev (another window edited it meanwhile) is refused.

use std::collections::VecDeque;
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
}

impl fmt::Display for QueueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            QueueError::Gone(why) | QueueError::Changed(why) => f.write_str(why),
            QueueError::Unsent(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for QueueError {}

/// The queued messages, first to go first. Items are shared: a snapshot
/// of the queue copies no text or image.
#[derive(Debug, Clone, Default)]
pub struct Queue {
    items: VecDeque<Arc<Item>>,
    /// The number the next item's id gets.
    next: u64,
}

impl Queue {
    /// A queue holding `items` again, as they were kept: their ids and
    /// revs stay, and new items get ids from `next` on, and after theirs
    /// (an id once given, even to an item sent since, is not given again).
    pub fn restore(items: Vec<Item>, next: u64) -> Queue {
        let after = (items.iter())
            .filter_map(|item| number(&item.id))
            .max()
            .map_or(1, |n| n + 1);
        let next = next.max(after);
        Queue {
            items: items.into_iter().map(Arc::new).collect(),
            next,
        }
    }

    /// Adds a message at the end: the item made.
    pub fn push(&mut self, text: &str, images: &[Image]) -> Arc<Item> {
        let n = self.next.max(1);
        self.next = n + 1;
        let item = Arc::new(Item {
            id: format!("q{n}"),
            rev: 1,
            text: text.into(),
            images: images.to_vec(),
        });
        self.items.push_back(Arc::clone(&item));
        item
    }

    /// Takes the first item, to send it.
    pub fn pop_front(&mut self) -> Option<Arc<Item>> {
        self.items.pop_front()
    }

    /// Puts an item taken from the queue back first in line.
    pub fn put_front(&mut self, item: Arc<Item>) {
        self.items.push_front(item);
    }

    /// The items, first to go first.
    pub fn items(&self) -> Vec<Arc<Item>> {
        self.items.iter().cloned().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    /// The number the next item's id gets: kept, so a restart does not
    /// give an id again.
    pub fn next(&self) -> u64 {
        self.next.max(1)
    }

    /// Changes item `id`'s text (its images stay): its rev goes up.
    pub fn edit(&mut self, id: &str, rev: u64, text: &str) -> Result<Arc<Item>, QueueError> {
        let at = self.find(id, rev)?;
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
        Ok(self.items.remove(at).unwrap_or_else(|| unreachable!()))
    }

    /// Moves item `id` to place `to` (0 goes first; past the end goes
    /// last).
    pub fn move_to(&mut self, id: &str, rev: u64, to: usize) -> Result<(), QueueError> {
        let item = self.withdraw(id, rev)?;
        let to = to.min(self.items.len());
        self.items.insert(to, item);
        Ok(())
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
        assert_eq!(queue.pop_front().unwrap().text, "one");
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
        queue.pop_front();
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
            },
            Item {
                id: "q2".into(),
                rev: 1,
                text: "b".into(),
                images: Vec::new(),
            },
        ];
        let mut queue = Queue::restore(kept.clone(), 0);
        let items: Vec<Item> = queue.items().iter().map(|i| Item::clone(i)).collect();
        assert_eq!(items, kept);
        assert_eq!(queue.push("c", &[]).id, "q5");
        assert_eq!(queue.next(), 6);
        // Ids given to items sent or withdrawn since are not given again.
        let mut drained = Queue::restore(Vec::new(), 9);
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
            }],
            0,
        );
        assert_eq!(odd.push("y", &[]).id, "q1");
    }
}
