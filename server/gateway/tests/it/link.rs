#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::warden_support;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use bytes::Bytes;
use h7_gateway::grants::{client_limits, gateway_limits};
use h7_gateway::link::{NoClassify, Outbound};
use h7_identity::{Level, Tools, verify};
use h7_kernel::{Envelope, Grant, Kind, MsgId};
use h7_warden::Origin;
use warden_support::*;

const DAY_S: u64 = 24 * 3600;

fn from_client(kind: Kind) -> Envelope {
    Envelope::new(kind, a(CLIENT), a(GATEWAY), Bytes::from_static(b"x"))
}

#[test]
fn events_must_name_a_stream_the_client_opened() {
    let w = warden();
    let g = grants(&w, Tools::All);
    let out = Outbound::new(w.warden.clone());
    let open = g.stamp(from_client(Kind::StreamOpen), NOW_MS).unwrap();
    let id = open.id;
    w.warden
        .check_envelope(open, Origin::Local, &NoClassify, NOW_MS)
        .unwrap();
    let ev = Envelope::new(Kind::Event, a(GATEWAY), a(CLIENT), Bytes::new()).caused_by(id);
    out.check(ev, NOW_MS).unwrap();
    let stray = Envelope::new(Kind::Event, a(GATEWAY), a(CLIENT), Bytes::new())
        .caused_by(MsgId::generate());
    let err = out.check(stray, NOW_MS).unwrap_err();
    assert_eq!(err.code(), "h7/unknown_cause");
}

#[test]
fn a_reply_closes_the_call() {
    let w = warden();
    let g = grants(&w, Tools::All);
    let out = Outbound::new(w.warden.clone());
    let call = g.stamp(from_client(Kind::Call), NOW_MS).unwrap();
    let id = call.id;
    w.warden
        .check_envelope(call, Origin::Local, &NoClassify, NOW_MS)
        .unwrap();
    let reply = || Envelope::new(Kind::Reply, a(GATEWAY), a(CLIENT), Bytes::new()).caused_by(id);
    out.check(reply(), NOW_MS).unwrap();
    let err = out.check(reply(), NOW_MS).unwrap_err();
    assert_eq!(err.code(), "h7/unknown_cause", "the call is closed");
}

#[test]
fn stamping_only_touches_ungranted_client_calls_and_opens() {
    let w = warden();
    let g = grants(&w, Tools::All);
    let stamped = g.stamp(from_client(Kind::Call), NOW_MS).unwrap();
    assert!(matches!(stamped.grant, Grant::Token(_)));
    let chunk = g.stamp(from_client(Kind::StreamChunk), NOW_MS).unwrap();
    assert!(matches!(chunk.grant, Grant::None));
    let svc = Envelope::new(
        Kind::Call,
        a("h7://you/laptop/svc/files"),
        a(GATEWAY),
        Bytes::new(),
    );
    assert!(matches!(g.stamp(svc, NOW_MS).unwrap().grant, Grant::None));
    let own = from_client(Kind::Call).with_grant(Grant::Ref(9));
    assert!(matches!(g.stamp(own, NOW_MS).unwrap().grant, Grant::Ref(9)));
}

#[test]
fn an_unstamped_client_call_is_refused() {
    let w = warden();
    let err = w
        .warden
        .check_envelope(from_client(Kind::Call), Origin::Local, &NoClassify, NOW_MS)
        .unwrap_err();
    assert_eq!(err.code(), "h7/grant_missing");
}

#[test]
fn tokens_are_reused_then_renewed_and_forgotten() {
    let w = warden();
    let g = grants(&w, Tools::All);
    let me = a(CLIENT);
    let t1 = g.token(&me, NOW_MS).unwrap();
    assert_eq!(g.token(&me, NOW_MS + 1000).unwrap(), t1);
    let late = NOW_MS + 13 * 3600 * 1000;
    let t2 = g.token(&me, late).unwrap();
    assert_ne!(t2, t1, "past half its life");
    g.forget(&me);
    assert_ne!(g.token(&me, late).unwrap(), t2);
}

#[test]
fn renew_always_mints_and_moves_expiry() {
    let w = warden();
    let g = grants(&w, Tools::All);
    let me = a(CLIENT);
    let t1 = g.token(&me, NOW_MS).unwrap();
    let (renewed, expires_ms) = g.renew(&me, NOW_MS).unwrap();
    assert_ne!(renewed, t1);
    assert_eq!(expires_ms, (NOW_MS / 1000 + DAY_S) * 1000);
    assert_eq!(g.token(&me, NOW_MS).unwrap(), renewed);
    let (_, cached_expiry) = g.token_with_expiry(&me, NOW_MS + 1000).unwrap();
    assert_eq!(cached_expiry, expires_ms);
}

#[test]
fn a_paired_template_applies_to_that_client_only() {
    let w = warden();
    let issuers = issuers(&w.node_key);
    let g = grants(&w, Tools::All);
    let me = a(CLIENT);
    let other = a("h7://you/laptop/client/tui-2");
    let before = g.token(&me, NOW_MS).unwrap();
    g.set_template(&me, client_limits(OWNER, Tools::only(["Read"])));
    let mine = g.token(&me, NOW_MS).unwrap();
    assert_ne!(mine, before, "set_template drops the cached token");
    let now_s = NOW_MS / 1000;
    let v = verify(&mine, &issuers, now_s).unwrap();
    assert_eq!(v.effective.tools, Tools::only(["Read"]));
    let theirs = g.token(&other, NOW_MS).unwrap();
    let v = verify(&theirs, &issuers, now_s).unwrap();
    assert_eq!(v.effective.tools, Tools::All);
    assert_eq!(v.effective.owner, OWNER);
    assert_eq!(v.effective.expires_at, now_s + DAY_S);
}

#[test]
fn gateway_limits_are_prompt_reply_at_i0() {
    let g = gateway_limits(OWNER);
    assert_eq!(g.owner, OWNER);
    assert_eq!(g.tools, Tools::only(["prompt:reply"]));
    assert_eq!(g.isolation, Level::I0);
    assert!(g.workspace.is_none());
    assert!(g.token_budget.is_none() && g.wall_budget_ms.is_none() && g.concurrency.is_none());
    let c = client_limits(OWNER, Tools::All);
    assert_eq!(c.isolation, Level::I1);
    assert_eq!(c.tools, Tools::All);
    assert_eq!(c.expires_at, 0);
}

/// A `set_template` (or `forget`) that runs while a token is being minted
/// from the old template must not let that token be cached afterwards:
/// the narrowing would be lost until the stale token is half used up.
#[test]
fn a_mint_in_flight_never_outlives_a_narrower_template() {
    let w = warden();
    let issuers = issuers(&w.node_key);
    let me = a(CLIENT);
    let narrow = Tools::only(["Read"]);
    for round in 0..40 {
        let g = grants(&w, Tools::All);
        let stop = AtomicBool::new(false);
        let minted = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    while !stop.load(Ordering::Relaxed) {
                        g.renew(&me, NOW_MS).unwrap();
                        minted.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
            while minted.load(Ordering::Relaxed) < 8 {
                std::thread::yield_now();
            }
            if round % 2 == 0 {
                g.set_template(&me, client_limits(OWNER, narrow.clone()));
            } else {
                g.forget(&me);
                g.set_template(&me, client_limits(OWNER, narrow.clone()));
            }
            // Stop at once: the mints still in flight began from the old
            // template, and none of them may be the one left cached.
            stop.store(true, Ordering::Relaxed);
        });
        let tok = g.token(&me, NOW_MS).unwrap();
        let v = verify(&tok, &issuers, NOW_MS / 1000).unwrap();
        assert_eq!(
            v.effective.tools, narrow,
            "round {round}: stale grant cached"
        );
    }
}
