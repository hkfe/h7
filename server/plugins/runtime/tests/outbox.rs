#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use h7_plugins_runtime::outbox::{BACKLOG, Outbox, Outgoing};

#[test]
fn ids_count_up_from_one_and_clones_share_them() {
    let (outbox, _rx) = Outbox::channel(4);
    let other = outbox.clone();
    assert_eq!(outbox.next_id(), 1);
    assert_eq!(other.next_id(), 2);
    assert_eq!(outbox.next_id(), 3);
}

#[test]
fn a_full_outbox_hands_the_item_back_and_never_blocks() {
    let (outbox, mut rx) = Outbox::channel(1);
    outbox.send(Outgoing::Close { id: 1 }).unwrap();
    let back = outbox.send(Outgoing::Close { id: 2 }).unwrap_err();
    assert_eq!(back, Outgoing::Close { id: 2 });
    assert_eq!(rx.try_recv().unwrap(), Outgoing::Close { id: 1 });
    outbox
        .send(Outgoing::Timer {
            id: 3,
            after: Duration::from_millis(5),
        })
        .unwrap();
}

#[test]
fn a_closed_outbox_hands_the_item_back() {
    let (outbox, rx) = Outbox::channel(4);
    drop(rx);
    assert!(outbox.send(Outgoing::Close { id: 1 }).is_err());
}

#[test]
fn post_waits_in_the_backlog_when_full_and_drain_sends_in_order() {
    let lua = mlua::Lua::new();
    let (outbox, mut rx) = Outbox::channel(1);
    outbox.install(&lua);
    Outbox::post(&lua, Outgoing::Close { id: 7 }).unwrap();
    Outbox::post(&lua, Outgoing::Close { id: 8 }).unwrap();
    Outbox::post(&lua, Outgoing::Close { id: 9 }).unwrap();
    assert_eq!(rx.try_recv().unwrap(), Outgoing::Close { id: 7 });
    assert_eq!(Outbox::drain(&lua).unwrap(), 1, "8 went out, 9 still waits");
    assert_eq!(rx.try_recv().unwrap(), Outgoing::Close { id: 8 });
    assert_eq!(Outbox::drain(&lua).unwrap(), 0);
    assert_eq!(rx.try_recv().unwrap(), Outgoing::Close { id: 9 });
}

#[test]
fn only_a_runaway_past_the_backlog_is_refused_with_busy() {
    let lua = mlua::Lua::new();
    let (outbox, _rx) = Outbox::channel(1);
    outbox.install(&lua);
    for id in 0..=BACKLOG as u64 {
        Outbox::post(&lua, Outgoing::Close { id }).unwrap();
    }
    let err = Outbox::post(&lua, Outgoing::Close { id: 0 }).unwrap_err();
    assert!(err.to_string().contains("h7/busy"), "{err}");
}

#[test]
fn a_vm_without_an_outbox_says_internal() {
    let lua = mlua::Lua::new();
    let err = Outbox::of(&lua).err().unwrap();
    assert!(err.to_string().contains("h7/internal"), "{err}");
}
