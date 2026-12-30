//! Event subscriptions (Plan 10 decision 10). A subscriber's `stream_open`
//! `Call { Method("subscribe"), args: <event name> }` is kept open, and each
//! event of that name comes back as a `Kind::Event` the Warden admits because
//! its cause is that open (Plan 4 Task 12). Bookkeeping of calls in flight
//! (Plan 7 decision 2): nothing is logged.
//!
//! Delivery keeps each subscriber's events in order. A busy subscriber gets
//! its own queue and one drainer task; the publisher never waits, and a slow
//! subscriber slows only its own deliveries.
//!
//! A `Cancel` from the subscriber ends its subscription without a reply: the
//! Warden closes the open on that `Cancel`, as for any stream. A subscriber
//! that stays busy past [`PATIENCE`], or lets [`QUEUE`] events pile up, gets
//! one `StreamClose` with `h7/svc_busy` and may subscribe again.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use h7_kernel::{Address, Body, Envelope, Kind, Letter, MsgId, Router, SendError};
use h7_services_api::pb::common::{Event, event};
use h7_services_api::rt::{self, ServiceError};
use prost::Message;
use tokio::time::Instant;

use crate::error::codes;

/// The method a subscription's `Call` names. It is not a schema method: every
/// service answers it for the events its schema declares.
pub const SUBSCRIBE: &str = "subscribe";
/// How long one event keeps retrying a busy subscriber (spec 10.1).
pub const PATIENCE: Duration = Duration::from_secs(60);
/// Events waiting for one busy subscriber before the subscription ends.
pub const QUEUE: usize = 1024;
/// The shortest wait before resending to a busy subscriber, so a
/// `retry_after` of zero cannot spin the drainer.
pub const MIN_RETRY: Duration = Duration::from_millis(10);

/// The tool a subscription to `key`'s events needs: `<key>:subscribe`.
pub fn tool(key: &str) -> String {
    format!("{key}:{SUBSCRIBE}")
}

/// The close error of a subscription to an event `key` does not declare.
pub fn unknown_event(key: &str, event: &str) -> ServiceError {
    ServiceError::new(
        codes::UNKNOWN_EVENT,
        format!("{key} has no event {event}"),
        "update the client or plugin that sent it, or tell its author",
    )
}

/// (service key, event name).
type Key = (String, String);
type Table = Arc<Mutex<HashMap<Key, Vec<Sub>>>>;

/// Where letters go: the kernel router, or a fake in unit tests.
trait Post: Send + Sync + 'static {
    fn post(&self, letter: Letter) -> Result<(), SendError>;
}

impl Post for Router {
    fn post(&self, letter: Letter) -> Result<(), SendError> {
        self.send(letter)
    }
}

#[derive(Clone)]
struct Sub {
    subscriber: Address,
    open: MsgId,
    /// The service's address: the `from` of every event.
    from: Address,
    event: String,
    queue: Arc<Mutex<Pending>>,
}

#[derive(Default)]
struct Pending {
    letters: VecDeque<Letter>,
    /// A send to this subscriber is in flight or a drainer owns the queue.
    /// While set, every new letter queues behind it, so letters leave in
    /// publish order even when publishes run at the same time.
    busy: bool,
    /// The subscription ended; later letters are dropped.
    closed: bool,
}

/// The node's open subscriptions. One `Arc<Subscriptions>` is shared by every
/// service host and the plugin host; [`attach`](Self::attach) gives it the
/// router once (`register` does this), and until then `publish` sends nothing.
#[derive(Default)]
pub struct Subscriptions {
    table: Table,
    post: OnceLock<Arc<dyn Post>>,
}

impl Subscriptions {
    /// Gives the router to send events with. The first call wins.
    pub fn attach(&self, router: Router) {
        self.attach_post(Arc::new(router));
    }

    fn attach_post(&self, post: Arc<dyn Post>) {
        // A second attach is ignored on purpose: one node, one router.
        let _ = self.post.set(post);
    }

    /// Keeps `open` from `subscriber` for `event` of the service at `service`.
    /// One subscription per (subscriber, service, event): a new open from the
    /// same subscriber replaces the old one (a restarted plugin subscribes
    /// again from its new incarnation).
    pub fn add(&self, service: &Address, event: &str, subscriber: Address, open: MsgId) {
        let key = service_key(service);
        let mut table = lock(&self.table);
        let subs = table.entry((key, event.to_owned())).or_default();
        subs.retain(|s| {
            let keep = s.subscriber != subscriber;
            if !keep {
                lock(&s.queue).close();
            }
            keep
        });
        subs.push(Sub {
            subscriber,
            open,
            from: service.clone(),
            event: event.to_owned(),
            queue: Arc::default(),
        });
    }

    /// Ends the subscription whose open is `open`. True when there was one.
    pub fn remove(&self, open: MsgId) -> bool {
        remove_open(&self.table, open, None)
    }

    /// Ends the subscription whose open is `open`, if `subscriber` opened it
    /// (a `Cancel` from anyone else leaves it alone). True when it did.
    pub fn remove_from(&self, subscriber: &Address, open: MsgId) -> bool {
        remove_open(&self.table, open, Some(subscriber))
    }

    /// Sends `body` (an encoded `<Event>Event`) to every subscriber of
    /// `event` of `service`. Returns how many it was sent or queued to.
    pub fn publish(&self, service: &Address, event: &str, body: &[u8]) -> usize {
        let Some(post) = self.post.get() else {
            return 0;
        };
        let subs: Vec<Sub> = lock(&self.table)
            .get(&(service_key(service), event.to_owned()))
            .cloned()
            .unwrap_or_default();
        if subs.is_empty() {
            return 0;
        }
        let payload = Event {
            name: Some(event::Name::Event(event.to_owned())),
            body: body.to_vec(),
        }
        .encode_to_vec();
        let mut sent = 0;
        for sub in subs {
            let letter = Envelope::new(
                Kind::Event,
                sub.from.clone(),
                sub.subscriber.clone(),
                Body::wire(payload.clone()),
            )
            .caused_by(sub.open);
            if self.deliver(post, &sub, letter) {
                sent += 1;
            }
        }
        sent
    }

    /// How many subscribers `event` of `service` has.
    pub fn count(&self, service: &Address, event: &str) -> usize {
        lock(&self.table)
            .get(&(service_key(service), event.to_owned()))
            .map_or(0, Vec::len)
    }

    /// Sends one letter in order: behind the queue while the subscriber is
    /// busy, else straight away. Never holds a lock across `post`.
    fn deliver(&self, post: &Arc<dyn Post>, sub: &Sub, letter: Letter) -> bool {
        {
            let mut q = lock(&sub.queue);
            if q.closed {
                return false;
            }
            if q.busy {
                if q.letters.len() >= QUEUE {
                    drop(q);
                    give_up(&self.table, post.as_ref(), sub, "its queue is full");
                    return false;
                }
                q.letters.push_back(letter);
                return true;
            }
            // This publish owns the subscriber until its send returns: a
            // concurrent publish queues behind it instead of overtaking it.
            q.busy = true;
        }
        match post.post(letter) {
            Ok(()) => {
                let mut q = lock(&sub.queue);
                if !q.closed {
                    if q.letters.is_empty() {
                        q.busy = false;
                    } else {
                        // Letters queued while this send was in flight.
                        drop(q);
                        self.spawn_drain(post.clone(), sub.clone(), Duration::ZERO);
                    }
                }
                true
            }
            Err(SendError::Busy {
                retry_after,
                letter,
            }) => {
                let mut q = lock(&sub.queue);
                if q.closed {
                    return false;
                }
                // Older than anything a concurrent publish queued meanwhile.
                q.letters.push_front(*letter);
                drop(q);
                self.spawn_drain(post.clone(), sub.clone(), retry_wait(retry_after));
                true
            }
            Err(err) => {
                end(&self.table, sub, &err.to_string());
                false
            }
        }
    }

    fn spawn_drain(&self, post: Arc<dyn Post>, sub: Sub, wait: Duration) {
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            end(&self.table, &sub, "no runtime to retry on");
            return;
        };
        rt.spawn(drain(self.table.clone(), post, sub, wait));
    }
}

impl Pending {
    fn close(&mut self) {
        self.closed = true;
        self.busy = false;
        self.letters.clear();
    }
}

/// Resends a busy subscriber's queue head until the queue is empty. Ends the
/// subscription if the head stays busy past [`PATIENCE`].
async fn drain(table: Table, post: Arc<dyn Post>, sub: Sub, mut wait: Duration) {
    let mut busy_since = Instant::now();
    loop {
        tokio::time::sleep(wait).await;
        let head = {
            let mut q = lock(&sub.queue);
            if q.closed {
                return;
            }
            match q.letters.pop_front() {
                Some(letter) => letter,
                None => {
                    q.busy = false;
                    return;
                }
            }
        };
        match post.post(head) {
            Ok(()) => {
                busy_since = Instant::now();
                wait = Duration::ZERO;
            }
            Err(SendError::Busy {
                retry_after,
                letter,
            }) => {
                if busy_since.elapsed() >= PATIENCE {
                    give_up(
                        &table,
                        post.as_ref(),
                        &sub,
                        "it stayed busy past the patience",
                    );
                    return;
                }
                let mut q = lock(&sub.queue);
                if q.closed {
                    return;
                }
                q.letters.push_front(*letter);
                wait = retry_wait(retry_after);
            }
            Err(err) => {
                end(&table, &sub, &err.to_string());
                return;
            }
        }
    }
}

/// How long to wait before resending after a Busy: the kernel's hint, but
/// never less than [`MIN_RETRY`].
fn retry_wait(retry_after: Duration) -> Duration {
    retry_after.max(MIN_RETRY)
}

/// Ends `sub`: removes it and drops what it had queued.
fn end(table: &Table, sub: &Sub, why: &str) {
    lock(&sub.queue).close();
    if remove_open(table, sub.open, None) {
        tracing::warn!(
            service = %sub.from,
            event = %sub.event,
            subscriber = %sub.subscriber,
            "subscription ended: {why}"
        );
    }
}

/// Ends `sub` because it stayed busy, and tells the subscriber with one
/// `StreamClose` (`h7/svc_busy`), tried once: it may subscribe again.
fn give_up(table: &Table, post: &dyn Post, sub: &Sub, why: &str) {
    end(table, sub, why);
    let error = ServiceError::new(
        codes::BUSY,
        format!("{} stopped sending {} events: {why}", sub.from, sub.event),
        "subscribe again",
    );
    let close = Envelope::new(
        Kind::StreamClose,
        sub.from.clone(),
        sub.subscriber.clone(),
        Body::wire(rt::stream_close(Some(error)).encode_to_vec()),
    )
    .caused_by(sub.open);
    if let Err(err) = post.post(close) {
        tracing::debug!(subscriber = %sub.subscriber, error = %err, "the subscription close was not delivered");
    }
}

fn remove_open(table: &Table, open: MsgId, subscriber: Option<&Address>) -> bool {
    let mut table = lock(table);
    let mut found = false;
    table.retain(|_, subs| {
        subs.retain(|s| {
            let keep = s.open != open || subscriber.is_some_and(|who| *who != s.subscriber);
            if !keep {
                lock(&s.queue).close();
                found = true;
            }
            keep
        });
        !subs.is_empty()
    });
    found
}

fn service_key(service: &Address) -> String {
    service
        .id()
        .map_or_else(|| service.to_string(), str::to_owned)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

    use super::*;

    /// Answers `busy` sends with Busy (retry after `retry`), refuses every
    /// send while `refuse` is set, and records what it accepts.
    struct Fake {
        busy: Mutex<usize>,
        retry: Duration,
        refuse: Mutex<bool>,
        tries: Mutex<usize>,
        got: Mutex<Vec<Letter>>,
    }

    impl Fake {
        fn new(busy: usize, retry: Duration) -> Arc<Fake> {
            Arc::new(Fake {
                busy: Mutex::new(busy),
                retry,
                refuse: Mutex::new(false),
                tries: Mutex::new(0),
                got: Mutex::new(Vec::new()),
            })
        }

        fn bodies(&self) -> Vec<Vec<u8>> {
            bodies(&self.got)
        }
    }

    fn bodies(got: &Mutex<Vec<Letter>>) -> Vec<Vec<u8>> {
        lock(got)
            .iter()
            .map(|l| {
                let wire = l.payload.as_wire().unwrap();
                Event::decode(wire.as_ref()).unwrap().body
            })
            .collect()
    }

    impl Post for Fake {
        fn post(&self, letter: Letter) -> Result<(), SendError> {
            *lock(&self.tries) += 1;
            if *lock(&self.refuse) {
                return Err(SendError::Refused {
                    code: "h7/unknown_cause",
                    message: "no such open".into(),
                });
            }
            let mut busy = lock(&self.busy);
            if *busy > 0 {
                *busy -= 1;
                return Err(SendError::Busy {
                    retry_after: self.retry,
                    letter: Box::new(letter),
                });
            }
            lock(&self.got).push(letter);
            Ok(())
        }
    }

    /// Blocks its first send until the test releases it, then accepts
    /// every send. Lets a test publish while another send is in flight.
    struct Gated {
        first: Mutex<Option<(SyncSender<()>, Receiver<()>)>>,
        got: Mutex<Vec<Letter>>,
    }

    impl Post for Gated {
        fn post(&self, letter: Letter) -> Result<(), SendError> {
            let gate = lock(&self.first).take();
            if let Some((entered, release)) = gate {
                entered.send(()).unwrap();
                release.recv().unwrap();
            }
            lock(&self.got).push(letter);
            Ok(())
        }
    }

    fn addr(kind: &str, id: &str) -> Address {
        Address::new("o", "n").unwrap().child(kind, id).unwrap()
    }

    fn svc() -> Address {
        addr("svc", "config")
    }

    fn world(fake: &Arc<Fake>) -> (Subscriptions, MsgId) {
        let subs = Subscriptions::default();
        subs.attach_post(fake.clone());
        let open = MsgId::from_u128(1);
        subs.add(&svc(), "saved", addr("client", "sub"), open);
        (subs, open)
    }

    #[test]
    fn publish_without_router_sends_nothing() {
        let subs = Subscriptions::default();
        subs.add(&svc(), "saved", addr("client", "sub"), MsgId::default());
        assert_eq!(subs.count(&svc(), "saved"), 1);
        assert_eq!(subs.publish(&svc(), "saved", b"x"), 0);
    }

    #[test]
    fn event_letter_names_the_event_and_its_open() {
        let fake = Fake::new(0, Duration::ZERO);
        let (subs, open) = world(&fake);
        assert_eq!(subs.publish(&svc(), "saved", b"x"), 1);
        let got = lock(&fake.got);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].kind, Kind::Event);
        assert_eq!(got[0].cause, Some(open));
        assert_eq!(got[0].from, svc());
        assert_eq!(got[0].to, addr("client", "sub"));
        let ev = Event::decode(got[0].payload.as_wire().unwrap().as_ref()).unwrap();
        assert_eq!(ev.name, Some(event::Name::Event("saved".into())));
        assert_eq!(ev.body, b"x");
    }

    #[test]
    fn resubscribe_replaces_the_old_open() {
        let fake = Fake::new(0, Duration::ZERO);
        let (subs, first) = world(&fake);
        let second = MsgId::from_u128(2);
        subs.add(&svc(), "saved", addr("client", "sub"), second);
        assert_eq!(subs.count(&svc(), "saved"), 1);
        assert!(!subs.remove(first));
        assert_eq!(subs.publish(&svc(), "saved", b"x"), 1);
        assert_eq!(lock(&fake.got)[0].cause, Some(second));
    }

    #[test]
    fn refused_send_ends_the_subscription() {
        let fake = Fake::new(0, Duration::ZERO);
        let (subs, _) = world(&fake);
        *lock(&fake.refuse) = true;
        assert_eq!(subs.publish(&svc(), "saved", b"x"), 0);
        assert_eq!(subs.count(&svc(), "saved"), 0);
    }

    #[test]
    fn only_the_subscriber_can_cancel_it() {
        let fake = Fake::new(0, Duration::ZERO);
        let (subs, open) = world(&fake);
        assert!(!subs.remove_from(&addr("client", "other"), open));
        assert_eq!(subs.count(&svc(), "saved"), 1);
        assert!(subs.remove_from(&addr("client", "sub"), open));
        assert_eq!(subs.count(&svc(), "saved"), 0);
    }

    #[test]
    fn remove_ends_it() {
        let fake = Fake::new(0, Duration::ZERO);
        let (subs, open) = world(&fake);
        assert!(subs.remove(open));
        assert!(!subs.remove(open));
        assert_eq!(subs.publish(&svc(), "saved", b"x"), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn busy_subscriber_gets_its_events_in_order() {
        let fake = Fake::new(3, Duration::from_millis(10));
        let (subs, _) = world(&fake);
        for i in 1..=5u8 {
            assert_eq!(subs.publish(&svc(), "saved", &[i]), 1);
        }
        // Publishing never waited: nothing has gone through yet.
        assert!(lock(&fake.got).is_empty());
        while lock(&fake.got).len() < 5 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert_eq!(
            fake.bodies(),
            vec![vec![1], vec![2], vec![3], vec![4], vec![5]]
        );
        assert_eq!(subs.count(&svc(), "saved"), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn full_queue_ends_the_subscription_with_one_close() {
        let fake = Fake::new(1, Duration::from_secs(5));
        let (subs, open) = world(&fake);
        // The first publish is sent, gets Busy and is queued; the drainer
        // never runs (paused clock, no await), so QUEUE publishes fill it.
        for _ in 0..QUEUE {
            assert_eq!(subs.publish(&svc(), "saved", b"x"), 1);
        }
        assert_eq!(subs.publish(&svc(), "saved", b"x"), 0);
        assert_eq!(subs.count(&svc(), "saved"), 0);
        // The subscriber is told, once, so it can subscribe again.
        let got = lock(&fake.got);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].kind, Kind::StreamClose);
        assert_eq!(got[0].cause, Some(open));
        let close = h7_services_api::pb::common::StreamClose::decode(
            got[0].payload.as_wire().unwrap().as_ref(),
        )
        .unwrap();
        assert_eq!(close.error.unwrap().code, codes::BUSY);
    }

    #[tokio::test(start_paused = true)]
    async fn busy_past_patience_ends_the_subscription() {
        let fake = Fake::new(usize::MAX, Duration::from_secs(5));
        let (subs, _) = world(&fake);
        assert_eq!(subs.publish(&svc(), "saved", b"x"), 1);
        while subs.count(&svc(), "saved") > 0 {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        assert!(lock(&fake.got).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn zero_retry_after_does_not_spin() {
        let fake = Fake::new(usize::MAX, Duration::ZERO);
        let (subs, _) = world(&fake);
        assert_eq!(subs.publish(&svc(), "saved", b"x"), 1);
        tokio::time::sleep(Duration::from_secs(1)).await;
        // One direct send, then at most one retry per MIN_RETRY.
        let tries = *lock(&fake.tries);
        let most = 2 + (1000 / MIN_RETRY.as_millis()) as usize;
        assert!(tries <= most, "{tries} tries in 1 s");
        assert_eq!(subs.count(&svc(), "saved"), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn publish_during_a_send_in_flight_queues_behind_it() {
        let (entered_tx, entered_rx) = sync_channel(1);
        let (release_tx, release_rx) = sync_channel(1);
        let gated = Arc::new(Gated {
            first: Mutex::new(Some((entered_tx, release_rx))),
            got: Mutex::new(Vec::new()),
        });
        let subs = Arc::new(Subscriptions::default());
        subs.attach_post(gated.clone());
        subs.add(&svc(), "saved", addr("client", "sub"), MsgId::from_u128(1));
        let first = {
            let subs = subs.clone();
            tokio::task::spawn_blocking(move || subs.publish(&svc(), "saved", &[1]))
        };
        // Letter 1 is now inside its send.
        tokio::task::spawn_blocking(move || entered_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(subs.publish(&svc(), "saved", &[2]), 1);
        assert!(lock(&gated.got).is_empty(), "letter 2 overtook letter 1");
        release_tx.send(()).unwrap();
        assert_eq!(first.await.unwrap(), 1);
        tokio::time::timeout(Duration::from_secs(5), async {
            while lock(&gated.got).len() < 2 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(bodies(&gated.got), vec![vec![1], vec![2]]);
        assert_eq!(subs.count(&svc(), "saved"), 1);
    }
}
