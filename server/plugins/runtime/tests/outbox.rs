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
fn only_a_runaway_past_the_backlog_is_refused_with_plugin_flood() {
    let lua = mlua::Lua::new();
    let (outbox, _rx) = Outbox::channel(1);
    outbox.install(&lua);
    for id in 0..=BACKLOG as u64 {
        Outbox::post(&lua, Outgoing::Close { id }).unwrap();
    }
    let err = Outbox::post(&lua, Outgoing::Close { id: 0 }).unwrap_err();
    assert!(err.to_string().contains("h7/plugin_flood"), "{err}");
}

#[test]
fn a_vm_without_an_outbox_says_internal() {
    let lua = mlua::Lua::new();
    let err = Outbox::of(&lua).err().unwrap();
    assert!(err.to_string().contains("h7/internal"), "{err}");
}

#[test]
fn post_sends_directly_again_once_drain_empties_the_backlog() {
    let lua = mlua::Lua::new();
    let (outbox, mut rx) = Outbox::channel(1);
    outbox.install(&lua);
    Outbox::post(&lua, Outgoing::Close { id: 1 }).unwrap();
    Outbox::post(&lua, Outgoing::Close { id: 2 }).unwrap();
    assert_eq!(rx.try_recv().unwrap(), Outgoing::Close { id: 1 });
    assert_eq!(Outbox::drain(&lua).unwrap(), 0);
    assert_eq!(rx.try_recv().unwrap(), Outgoing::Close { id: 2 });
    Outbox::post(&lua, Outgoing::Close { id: 3 }).unwrap();
    assert_eq!(
        rx.try_recv().unwrap(),
        Outgoing::Close { id: 3 },
        "an empty backlog sends straight to the outbox"
    );
    assert_eq!(Outbox::drain(&lua).unwrap(), 0);
}

#[test]
fn a_closed_outbox_drops_posts_instead_of_calling_the_plugin_a_flood() {
    let lua = mlua::Lua::new();
    let (outbox, rx) = Outbox::channel(1);
    outbox.install(&lua);
    drop(rx);
    for id in 0..=(BACKLOG as u64 + 10) {
        Outbox::post(&lua, Outgoing::Close { id }).unwrap();
    }
    assert_eq!(Outbox::drain(&lua).unwrap(), 0);
}

#[test]
fn drain_drops_the_backlog_once_the_outbox_closes() {
    let lua = mlua::Lua::new();
    let (outbox, rx) = Outbox::channel(1);
    outbox.install(&lua);
    for id in 0..5 {
        Outbox::post(&lua, Outgoing::Close { id }).unwrap();
    }
    drop(rx);
    assert_eq!(
        Outbox::drain(&lua).unwrap(),
        0,
        "nothing waits for a closed outbox"
    );
}
