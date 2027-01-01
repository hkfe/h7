//! The send queue's rules (0.5's queue, on the 0.6 log): ids never given
//! twice, every change names the rev it saw, one message per turn's end
//! unless paused, and the record holds the whole queue. Then the thread:
//! a message sent while a turn runs waits for its end, and the queue
//! calls change what waits.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::support;

use std::time::Duration;

use h7_kernel::{Address, Body};
use h7_services_api::pb;
use h7_store::catchup::CatchUp;
use h7_threads::kinds::tree;
use h7_threads::msg::{Say, ThreadMsg, ThreadReply};
use h7_threads::queue::{MAX_QUEUED, Queue, QueueRefusal, QueuedImage};
use h7_threads::state::ThreadState;
use prost::Message;
use support::{Rig, a, create, rig};

fn fake_queue(texts: &[&str]) -> Queue {
    let mut q = Queue::default();
    for t in texts {
        q.push((*t).to_owned(), Vec::new()).unwrap();
    }
    q
}

fn texts(q: &Queue) -> Vec<&str> {
    q.items().iter().map(|i| i.text.as_str()).collect()
}

#[test]
fn messages_go_one_per_turn_end_first_first_with_ids_never_given_twice() {
    let mut q = fake_queue(&["a", "b"]);
    let ids: Vec<&str> = q.items().iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, ["q1", "q2"]);
    assert_eq!(q.take_next().unwrap().text, "a");
    assert_eq!(q.push("c".into(), Vec::new()).unwrap(), "q3");
    assert_eq!(texts(&q), ["b", "c"]);
    // The record holds it whole: read back, the next id is still new.
    let mut again = Queue::from_event(&q.to_event());
    assert_eq!(again, q);
    assert_eq!(again.push("d".into(), Vec::new()).unwrap(), "q4");
}

#[test]
fn a_change_names_the_rev_it_saw() {
    // (op, id, rev) -> refused?
    type Op = fn(&mut Queue, &str, u64) -> Result<(), QueueRefusal>;
    let ops: [(&str, Op); 4] = [
        ("edit", |q, id, rev| {
            q.edit(id, rev, "new".into()).map(|_| ())
        }),
        ("withdraw", |q, id, rev| q.withdraw(id, rev).map(|_| ())),
        ("move", |q, id, rev| q.move_to(id, rev, 0)),
        ("send_now", |q, id, rev| q.send_now(id, rev)),
    ];
    for (name, op) in ops {
        for (id, rev, ok) in [("q2", 1, true), ("q2", 2, false), ("q9", 1, false)] {
            let mut q = fake_queue(&["a", "b"]);
            assert_eq!(op(&mut q, id, rev).is_ok(), ok, "{name} {id}@{rev}");
            if !ok {
                assert_eq!(op(&mut q, id, rev), Err(QueueRefusal::Changed), "{name}");
                assert_eq!(texts(&q), ["a", "b"], "{name}: a refusal changes nothing");
            }
        }
    }
}

#[test]
fn edits_raise_the_rev_and_moves_and_withdrawals_reorder() {
    let mut q = fake_queue(&["a", "b", "c"]);
    assert_eq!(q.edit("q1", 1, "A".into()), Ok(2));
    assert_eq!(q.edit("q1", 1, "x".into()), Err(QueueRefusal::Changed));
    q.move_to("q1", 2, 99).unwrap();
    assert_eq!(texts(&q), ["b", "c", "A"]);
    q.withdraw("q3", 1).unwrap();
    assert_eq!(texts(&q), ["b", "A"]);
    q.send_now("q1", 2).unwrap();
    assert_eq!(texts(&q), ["A", "b"]);
}

#[test]
fn a_paused_queue_sends_nothing_until_send_now_or_a_new_message() {
    let mut q = fake_queue(&["a", "b"]);
    q.pause();
    assert!(q.is_paused());
    assert_eq!(q.take_next(), None);
    q.send_now("q2", 1).unwrap();
    assert_eq!(q.take_next().unwrap().text, "b");
    q.pause();
    q.push("c".into(), Vec::new()).unwrap();
    assert!(!q.is_paused());
    // An empty queue never stays paused.
    let mut empty = Queue::default();
    empty.pause();
    assert!(!empty.is_paused());
    // A message that could not be sent goes back first, and the queue waits.
    let mut q = fake_queue(&["a", "b"]);
    let a = q.take_next().unwrap();
    q.put_back(a);
    assert_eq!(texts(&q), ["a", "b"]);
    assert!(q.is_paused());
}

#[test]
fn a_held_message_goes_only_by_send_now_also_once_read_back() {
    let mut q = fake_queue(&["for work", "for work too"]);
    q.hold_all();
    assert!(q.is_paused());
    // A "send now" from before meant the other account.
    assert_eq!(q.send_now("q1", 1), Err(QueueRefusal::Changed));
    q.resume();
    assert_eq!((q.is_paused(), q.take_next()), (true, None));
    // A new message goes, and those stay.
    q.push("new".into(), Vec::new()).unwrap();
    let mut q = Queue::from_event(&q.to_event());
    assert!(!q.is_paused());
    assert_eq!(q.take_next().unwrap().text, "new");
    assert_eq!((q.is_paused(), q.take_next()), (true, None));
    // Changed or moved, one still waits for a person to send it.
    q.edit("q1", 2, "for whom?".into()).unwrap();
    q.move_to("q2", 2, 0).unwrap();
    q.push("newer".into(), Vec::new()).unwrap();
    q.withdraw("q4", 1).unwrap();
    assert_eq!((q.is_paused(), q.take_next()), (true, None));
    q.send_now("q1", 3).unwrap();
    assert_eq!(q.take_next().unwrap().text, "for whom?");
    assert_eq!((q.is_paused(), texts(&q)), (true, vec!["for work too"]));
}

#[test]
fn a_full_queue_takes_no_more_and_images_are_kept_by_hash() {
    let mut q = Queue::default();
    for i in 0..MAX_QUEUED {
        q.push(i.to_string(), Vec::new()).unwrap();
    }
    assert_eq!(
        q.push("one more".into(), Vec::new()),
        Err(QueueRefusal::Full)
    );
    let img = QueuedImage {
        hash: vec![7; 32],
        media_type: "image/png".into(),
    };
    let mut q = Queue::default();
    q.push("look".into(), vec![img.clone()]).unwrap();
    assert_eq!(Queue::from_event(&q.to_event()).items()[0].images, [img]);
}

fn say(text: &str) -> ThreadMsg {
    ThreadMsg::Say(Say {
        text: text.into(),
        images: vec![],
    })
}

/// The thread's state folded from its log.
async fn state(r: &Rig, t: &Address) -> ThreadState {
    let mut s = ThreadState::new(t);
    let CatchUp::Entries { entries, .. } = r
        .store
        .logs()
        .catch_up(t, 0, h7_kernel::genesis_hash(t), 10_000)
        .await
        .unwrap()
    else {
        panic!("entries")
    };
    for e in entries {
        s.apply(t, &e.entry, e.hash, &h7_threads::facts::JsonFacts);
    }
    s
}

fn queued(s: &ThreadState) -> Vec<String> {
    s.queue.items().iter().map(|i| i.text.clone()).collect()
}

fn inputs(r: &Rig) -> Vec<String> {
    r.host.seen.inputs.lock().unwrap().clone()
}

/// A wire call of `method`, as a client sends it: the ok bytes or the
/// error's code.
async fn call(r: &mut Rig, t: &Address, method: &str, args: Vec<u8>) -> Result<Vec<u8>, String> {
    let body = Body::wire(
        pb::common::Call {
            target: Some(pb::common::call::Target::Method(method.into())),
            args,
        }
        .encode_to_vec(),
    );
    let got = r.call_body(t, body).await;
    let reply = pb::common::Reply::decode(got.as_wire().expect("a wire reply").as_ref()).unwrap();
    match reply.result.expect("a result") {
        pb::common::reply::Result::Ok(bytes) => Ok(bytes),
        pb::common::reply::Result::Error(e) => Err(e.code),
    }
}

/// A thread whose turn waits on a question (the fake CLI's `question`):
/// it runs until [`answer`].
pub(crate) async fn asking(r: &mut Rig, t: &Address) {
    r.call(t, create("queue")).await;
    assert_eq!(r.call(t, say("question")).await, ThreadReply::Accepted);
}

/// Answers the open question, which ends the turn.
pub(crate) async fn answer(r: &mut Rig, t: &Address) {
    let mut id = String::new();
    for _ in 0..500 {
        let CatchUp::Entries { entries, .. } = r
            .store
            .logs()
            .catch_up(t, 0, h7_kernel::genesis_hash(t), 10_000)
            .await
            .unwrap()
        else {
            panic!("entries")
        };
        if let Some(e) = entries.iter().find(|e| e.entry.kind == tree::PROMPT_OPEN) {
            id = pb::tree::PromptOpenEvent::decode(e.entry.payload.as_ref())
                .unwrap()
                .id;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!id.is_empty(), "no prompt opened");
    let args = pb::prompt::ReplyRequest {
        prompt: t.child("prompt", &id).unwrap().to_string(),
        answer: Some("A".into()),
        by: Some("h7://you/laptop/client/phone".into()),
        timed_out: false,
    };
    call(r, t, "reply", args.encode_to_vec()).await.unwrap();
}

#[tokio::test]
async fn messages_sent_during_a_turn_wait_and_go_one_per_turn_end() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/41");
    asking(&mut r, &t).await;
    assert_eq!(r.call(&t, say("two")).await, ThreadReply::Accepted);
    assert_eq!(r.call(&t, say("three")).await, ThreadReply::Accepted);
    assert_eq!(queued(&state(&r, &t).await), ["two", "three"]);
    assert_eq!(inputs(&r), ["question"]);
    answer(&mut r, &t).await;
    r.until("both queued messages", || inputs(&r).len() == 3)
        .await;
    assert_eq!(inputs(&r), ["question", "two", "three"]);
    assert!(state(&r, &t).await.queue.is_empty());
}

#[tokio::test]
async fn the_queue_calls_change_what_waits() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/42");
    asking(&mut r, &t).await;
    r.call(&t, say("a")).await;
    r.call(&t, say("b")).await;
    let edit = |id: &str, rev: u64, text: &str| {
        pb::thread::QueueEditRequest {
            id: id.into(),
            rev,
            text: text.into(),
        }
        .encode_to_vec()
    };
    let got = call(&mut r, &t, "queue_edit", edit("q1", 1, "A"))
        .await
        .unwrap();
    assert_eq!(
        pb::thread::QueueEditReply::decode(got.as_slice())
            .unwrap()
            .rev,
        2
    );
    // Every refusal names the same code: the caller reads the queue again.
    let stale = [
        ("queue_edit", edit("q1", 1, "x")),
        ("queue_edit", edit("q9", 1, "x")),
        (
            "queue_withdraw",
            pb::thread::QueueWithdrawRequest {
                id: "q2".into(),
                rev: 5,
            }
            .encode_to_vec(),
        ),
        (
            "queue_move",
            pb::thread::QueueMoveRequest {
                id: "q9".into(),
                rev: 1,
                to: 0,
            }
            .encode_to_vec(),
        ),
        (
            "queue_send_now",
            pb::thread::QueueSendNowRequest {
                id: "q1".into(),
                rev: 1,
            }
            .encode_to_vec(),
        ),
    ];
    for (method, args) in stale {
        assert_eq!(
            call(&mut r, &t, method, args).await,
            Err("h7/thread_queue_changed".to_owned()),
            "{method}"
        );
    }
    let mv = pb::thread::QueueMoveRequest {
        id: "q2".into(),
        rev: 1,
        to: 0,
    };
    call(&mut r, &t, "queue_move", mv.encode_to_vec())
        .await
        .unwrap();
    assert_eq!(queued(&state(&r, &t).await), ["b", "A"]);
    let wd = pb::thread::QueueWithdrawRequest {
        id: "q1".into(),
        rev: 2,
    };
    call(&mut r, &t, "queue_withdraw", wd.encode_to_vec())
        .await
        .unwrap();
    assert_eq!(queued(&state(&r, &t).await), ["b"]);
    // An interrupt pauses what waits; send now sends it all the same.
    r.call(&t, ThreadMsg::Interrupt).await;
    assert!(state(&r, &t).await.queue.is_paused());
    answer(&mut r, &t).await;
    let now = pb::thread::QueueSendNowRequest {
        id: "q2".into(),
        rev: 1,
    };
    call(&mut r, &t, "queue_send_now", now.encode_to_vec())
        .await
        .unwrap();
    r.until("the message sent now", || inputs(&r).len() == 2)
        .await;
    assert_eq!(inputs(&r), ["question", "b"]);
}
