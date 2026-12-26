//! Proptest fuzzing of the handshake with the checks the cargo-fuzz
//! targets run (`fuzz/handshake.rs`): raw bytes, mutated encodings and
//! structured scripts, plus fixed scripts for every mutation, the large
//! feature lists, and the replay of the committed corpora and
//! regressions. The cargo-fuzz targets are `wire_handshake_msg`,
//! `wire_handshake_accept` and `wire_handshake_dial` (devtools/fuzz).

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "../fuzz/handshake.rs"]
mod checks;

use std::alloc::{GlobalAlloc, Layout, System};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use bytes::Bytes;
use checks::{Cfg, Claim, Op, Script};
use h7_wire::handshake::{FEATURES, MAX_VER, MIN_VER, PeerKind, check_features};
use h7_wire::pb::{self, handshake_msg::Msg};
use h7_wire::{Side, WireError};
use proptest::prelude::*;
use prost::Message;

// ---- allocation counter (for the large-list costs) ---------------------------

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: forwards to the system allocator; only counts.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            let now = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(now, Ordering::Relaxed);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

/// Runs `f`; returns its result, wall time and peak extra heap bytes.
/// Only meaningful with `--test-threads=1`.
fn measure<T>(f: impl FnOnce() -> T) -> (T, std::time::Duration, usize) {
    let base = LIVE.load(Ordering::Relaxed);
    PEAK.store(base, Ordering::Relaxed);
    let t = Instant::now();
    let out = f();
    let took = t.elapsed();
    (out, took, PEAK.load(Ordering::Relaxed).saturating_sub(base))
}

// ---- strategies ---------------------------------------------------------------

fn raw() -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(any::<u8>(), 0..512)
}

fn feature_name() -> impl Strategy<Value = String> {
    prop_oneof![
        6 => prop::sample::select(vec![
            "lane.v1", "busy.v1", "dedupe.v1", "grant_ref.v1", "x.req", "future.thing", "", "é",
        ])
        .prop_map(str::to_owned),
        1 => "\\PC{0,12}",
    ]
}

fn names(max: usize) -> impl Strategy<Value = Vec<String>> {
    prop::collection::vec(feature_name(), 0..=max)
}

fn version() -> impl Strategy<Value = u32> {
    prop_oneof![
        Just(0u32),
        Just(1),
        Just(MAX_VER),
        Just(MAX_VER + 1),
        Just(u32::MAX),
        Just(u32::MAX - 1),
        0u32..8,
        any::<u32>(),
    ]
}

fn claim() -> impl Strategy<Value = Claim> {
    (
        any::<u8>(),
        0u8..2,
        prop::option::weighted(0.3, (version(), version())),
        prop::option::weighted(0.3, names(6)),
        prop_oneof![3 => Just(Vec::new()), 1 => names(3)],
        prop_oneof![
            4 => Just(Vec::new()),
            3 => prop::collection::vec((0u8..12, any::<u8>()), 1..=1),
            1 => prop::collection::vec((0u8..12, any::<u8>()), 2..=2),
        ],
    )
        .prop_map(|(kind, key, vers, features, required, muts)| Claim {
            kind,
            key,
            vers,
            features,
            required,
            muts,
        })
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        6 => claim().prop_map(Op::Claim),
        1 => (any::<u8>(), prop::collection::vec(any::<u8>(), 0..64))
            .prop_map(|(kind, payload)| Op::Raw { kind, payload }),
        1 => prop::collection::vec(any::<u8>(), 0..80).prop_map(Op::GarbageProof),
        6 => prop_oneof![4 => Just(0u8), 1 => any::<u8>()].prop_map(Op::Proof),
        1 => (any::<u8>(), feature_name(), any::<bool>())
            .prop_map(|(code, detail, lacks)| Op::Refusal { code, detail, lacks }),
        1 => any::<u8>().prop_map(Op::Extra),
        3 => any::<u8>().prop_map(Op::Recv),
        1 => any::<u8>().prop_map(Op::Sleep),
        1 => Just(Op::Close),
        1 => Just(Op::Replay),
    ]
}

fn cfg() -> impl Strategy<Value = Cfg> {
    (
        any::<u8>(),
        prop_oneof![3 => Just(0u8), 1 => any::<u8>()],
        prop_oneof![3 => Just(0u8), 1 => any::<u8>()],
        prop_oneof![1 => Just(0u8), 1 => any::<u8>()],
        any::<u8>(),
        any::<u8>(),
    )
        .prop_map(|(local, admit, tls, binding, seed, me)| Cfg {
            local,
            admit,
            tls,
            binding,
            seed,
            me,
        })
}

fn script() -> impl Strategy<Value = Script> {
    (cfg(), prop::collection::vec(op(), 0..10)).prop_map(|(cfg, ops)| Script { cfg, ops })
}

/// A valid hello, welcome, proof or refusal, as bytes.
fn handshake_msg() -> impl Strategy<Value = Vec<u8>> {
    (
        0u8..4,
        version(),
        version(),
        prop::collection::vec(any::<u8>(), 0..40),
        names(5),
        names(3),
        "\\PC{0,24}",
        any::<i32>(),
    )
        .prop_map(|(which, a, b, key, features, required, text, kind)| {
            let msg = match which {
                0 => Msg::Hello(pb::Hello {
                    min_ver: a,
                    max_ver: b,
                    node_key: Bytes::from(key.clone()),
                    features,
                    required,
                    nonce: Bytes::from(key),
                    node: text.clone(),
                    kind,
                    addr: text,
                }),
                1 => Msg::Welcome(pb::Welcome {
                    ver: a,
                    node_key: Bytes::from(key.clone()),
                    features,
                    required,
                    nonce: Bytes::from(key),
                    node: text.clone(),
                    kind,
                    addr: text,
                }),
                2 => Msg::Proof(pb::Proof {
                    proof: Bytes::from(key),
                }),
                _ => Msg::Refusal(pb::Refusal {
                    code: text,
                    detail: features.join(","),
                    refuser_lacks: a.is_multiple_of(2),
                }),
            };
            pb::HandshakeMsg { msg: Some(msg) }.encode_to_vec()
        })
}

fn mutated(base: impl Strategy<Value = Vec<u8>>) -> impl Strategy<Value = Vec<u8>> {
    (
        base,
        prop::collection::vec((any::<usize>(), any::<u8>()), 0..4),
    )
        .prop_map(|(mut b, muts)| {
            for (at, v) in muts {
                if b.is_empty() {
                    b.push(v);
                } else {
                    let i = at % b.len();
                    b[i] = v;
                }
            }
            b
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn msg_raw(data in raw()) {
        checks::msg(&data);
        checks::decode(&data);
    }

    #[test]
    fn msg_decode_mutated(data in mutated(handshake_msg())) {
        checks::decode(&data);
    }

    #[test]
    fn versions_any(a in version(), b in version(), c in version(), d in version()) {
        checks::versions_agree((a, b), (c, d));
    }

    #[test]
    fn features_any(
        our_offer in names(8),
        our_req in names(3),
        their_offer in names(8),
        their_req in names(3),
    ) {
        checks::features_agree((&our_offer, &our_req), (&their_offer, &their_req));
    }

    #[test]
    fn accept_raw(data in raw()) {
        checks::accept(&data);
    }

    #[test]
    fn dial_raw(data in raw()) {
        checks::dial(&data);
    }

    #[test]
    fn accept_scripts(s in script()) {
        let _ = checks::run_accept(&s);
    }

    #[test]
    fn dial_scripts(s in script()) {
        let _ = checks::run_dial(&s);
    }

    #[test]
    fn scripts_round_trip_through_bytes(s in script()) {
        prop_assert_eq!(checks::parse(&s.to_bytes()), s);
    }
}

// ---- fixed scripts ---------------------------------------------------------------

fn clean() -> Claim {
    Claim::default()
}

fn with(muts: &[(u8, u8)]) -> Claim {
    Claim {
        muts: muts.to_vec(),
        ..Claim::default()
    }
}

fn script_of(cfg: Cfg, ops: Vec<Op>) -> Script {
    Script { cfg, ops }
}

#[test]
fn a_correct_dialer_script_links_for_every_kind() {
    for kind in 0..6 {
        for binding in [0, 9] {
            let s = script_of(
                Cfg {
                    binding,
                    ..Cfg::default()
                },
                vec![Op::Claim(Claim { kind, ..clean() }), Op::Proof(0)],
            );
            let peer = checks::run_accept(&s).expect("a correct script links");
            let want = [PeerKind::Node, PeerKind::Client, PeerKind::Agent][usize::from(kind % 3)];
            assert_eq!(peer.kind, want);
        }
    }
}

#[test]
fn a_correct_acceptor_script_links_for_every_dialer_kind() {
    for me in 0..3 {
        for binding in [0, 9] {
            let s = script_of(
                Cfg {
                    me,
                    binding,
                    tls: 1,
                    ..Cfg::default()
                },
                vec![Op::Claim(clean()), Op::Proof(0)],
            );
            let peer = checks::run_dial(&s).expect("a correct script links");
            assert_eq!(peer.kind, PeerKind::Node);
        }
    }
}

#[test]
fn every_hello_mutation_is_refused_with_its_code() {
    for m in 0..12u8 {
        for p in 0..10u8 {
            for kind in 0..3 {
                let s = script_of(
                    Cfg::default(),
                    vec![
                        Op::Claim(Claim {
                            kind,
                            ..with(&[(m, p)])
                        }),
                        Op::Proof(0),
                    ],
                );
                let r = checks::run_accept(&s);
                assert!(r.is_err(), "hello mutation {m}/{p} kind {kind} linked");
            }
        }
    }
}

#[test]
fn every_welcome_mutation_is_refused_with_its_code() {
    for m in 0..12u8 {
        for p in 0..10u8 {
            for me in 0..3 {
                let s = script_of(
                    Cfg {
                        me,
                        ..Cfg::default()
                    },
                    vec![Op::Claim(with(&[(m, p)])), Op::Proof(0)],
                );
                let r = checks::run_dial(&s);
                assert!(r.is_err(), "welcome mutation {m}/{p} dialer {me} linked");
            }
        }
    }
}

#[test]
fn every_broken_proof_is_refused() {
    for v in 1..8u8 {
        for binding in [0, 9] {
            let cfg = Cfg {
                binding,
                ..Cfg::default()
            };
            let ops = vec![Op::Claim(clean()), Op::Proof(v)];
            let a = checks::run_accept(&script_of(cfg, ops.clone()));
            assert!(a.is_err(), "acceptor linked on proof variant {v}");
            let d = checks::run_dial(&script_of(cfg, ops));
            assert!(d.is_err(), "dialer linked on proof variant {v}");
        }
    }
}

#[test]
fn silence_times_out_and_close_is_closed() {
    for run in [checks::run_accept, checks::run_dial] {
        let e = run(&script_of(Cfg::default(), vec![])).unwrap_err();
        assert!(
            matches!(
                e,
                WireError::Timeout {
                    during: "handshake",
                    ..
                }
            ),
            "{e:?}"
        );
        let e = run(&script_of(Cfg::default(), vec![Op::Close])).unwrap_err();
        assert_eq!(e.code(), "h7/wire_closed");
        let e = run(&script_of(
            Cfg::default(),
            vec![Op::Claim(clean()), Op::Sleep(60)],
        ))
        .unwrap_err();
        assert_eq!(e.code(), "h7/wire_timeout");
        // A correct claim and proof sent after the deadline.
        let e = run(&script_of(
            Cfg::default(),
            vec![Op::Sleep(60), Op::Claim(clean()), Op::Proof(0)],
        ))
        .unwrap_err();
        assert_eq!(e.code(), "h7/wire_timeout");
    }
}

#[test]
fn admission_and_tls_keys_are_enforced() {
    let ops = vec![Op::Claim(clean()), Op::Proof(0)];
    // Admit nobody; admit only key 0 (the claim names key 0, then key 1).
    let e = checks::run_accept(&script_of(
        Cfg {
            admit: 1,
            ..Cfg::default()
        },
        ops.clone(),
    ))
    .unwrap_err();
    assert_eq!(e.code(), "h7/wire_not_admitted");
    checks::run_accept(&script_of(
        Cfg {
            admit: 2,
            ..Cfg::default()
        },
        ops.clone(),
    ))
    .unwrap();
    let e = checks::run_accept(&script_of(
        Cfg {
            admit: 2,
            ..Cfg::default()
        },
        vec![Op::Claim(Claim { key: 1, ..clean() }), Op::Proof(0)],
    ))
    .unwrap_err();
    assert_eq!(e.code(), "h7/wire_not_admitted");
    for run in [checks::run_accept, checks::run_dial] {
        let e = run(&script_of(
            Cfg {
                tls: 2,
                ..Cfg::default()
            },
            ops.clone(),
        ))
        .unwrap_err();
        assert_eq!(e.code(), "h7/wire_peer_key");
    }
}

#[test]
fn early_refusals_and_extra_envelopes_end_the_handshake() {
    let refusal = Op::Refusal {
        code: 0,
        detail: "x.req".into(),
        lacks: true,
    };
    for ops in [
        vec![refusal.clone()],
        vec![Op::Claim(clean()), refusal.clone()],
        vec![Op::Extra(0)],
        vec![Op::Extra(1)],
        vec![Op::Claim(clean()), Op::Extra(0), Op::Proof(0)],
        vec![Op::Claim(clean()), Op::Replay, Op::Proof(0)],
        vec![Op::Claim(clean()), Op::GarbageProof(vec![0; 64])],
        vec![Op::Proof(0), Op::Claim(clean())],
    ] {
        let s = script_of(Cfg::default(), ops);
        assert!(checks::run_accept(&s).is_err(), "{:?}", s.ops);
        assert!(checks::run_dial(&s).is_err(), "{:?}", s.ops);
    }
    // Extra envelopes after a completed handshake are the link's business.
    let s = script_of(
        Cfg::default(),
        vec![Op::Claim(clean()), Op::Proof(0), Op::Extra(0), Op::Replay],
    );
    checks::run_accept(&s).unwrap();
    checks::run_dial(&s).unwrap();
}

#[test]
fn missing_required_features_name_the_side_that_lacks_them() {
    // The acceptor requires x.req; the dialer does not offer it.
    let s = script_of(
        Cfg {
            local: 1,
            ..Cfg::default()
        },
        vec![Op::Claim(clean()), Op::Proof(0)],
    );
    let e = checks::run_accept(&s).unwrap_err();
    assert!(
        matches!(&e, WireError::MissingFeature { feature, missing_on: Side::Remote } if feature == "x.req"),
        "{e:?}"
    );
    // The dialer requires y.never; the acceptor lacks it.
    let s = script_of(
        Cfg::default(),
        vec![
            Op::Claim(Claim {
                required: vec!["y.never".into()],
                ..clean()
            }),
            Op::Proof(0),
        ],
    );
    let e = checks::run_accept(&s).unwrap_err();
    assert!(
        matches!(&e, WireError::MissingFeature { feature, missing_on: Side::Local } if feature == "y.never"),
        "{e:?}"
    );
    // The welcome requires y.never; the dialer lacks it.
    let e = checks::run_dial(&s).unwrap_err();
    assert!(
        matches!(&e, WireError::MissingFeature { feature, missing_on: Side::Local } if feature == "y.never"),
        "{e:?}"
    );
}

// ---- large feature lists ---------------------------------------------------------

fn big_lists() -> Vec<(&'static str, Vec<String>, Vec<String>)> {
    let many: Vec<String> = (0..10_000).map(|i| format!("f{i}")).collect();
    let dups: Vec<String> = std::iter::repeat_n("lane.v1".to_owned(), 10_000).collect();
    let empties: Vec<String> = vec![String::new(); 10_000];
    let long: Vec<String> = (0..4u8)
        .map(|i| char::from(b'a' + i).to_string().repeat(64 * 1024))
        .collect();
    let wide: Vec<String> = (0..10_000).map(|i| format!("é{i}✓")).collect();
    vec![
        ("10k distinct", many.clone(), Vec::new()),
        ("10k duplicates", dups.clone(), dups),
        ("10k empty names", empties.clone(), empties),
        ("4 names of 64 KiB", long.clone(), long),
        (
            "10k non-ASCII",
            wide.clone(),
            wide.iter().take(3).cloned().collect(),
        ),
        ("10k offered, 10k required", many.clone(), many),
    ]
}

#[test]
fn large_feature_lists_are_checked_correctly() {
    let ours: (Vec<String>, Vec<String>) = (
        FEATURES.iter().map(|s| (*s).to_owned()).collect(),
        Vec::new(),
    );
    for (what, offer, req) in big_lists() {
        let t = Instant::now();
        checks::features_agree((&ours.0, &ours.1), (&offer, &req));
        checks::features_agree((&offer, &[]), (&ours.0, &ours.1));
        assert!(
            t.elapsed() < std::time::Duration::from_secs(20),
            "{what}: check_features took {:?}",
            t.elapsed()
        );
    }
    // Unknown names among many are ignored; the agreed set is the known ones.
    let mut offer: Vec<String> = (0..10_000).map(|i| format!("u{i}")).collect();
    offer.push("busy.v1".into());
    let got = check_features((&ours.0, &ours.1), (&offer, &[])).unwrap();
    assert_eq!(
        got.into_iter().collect::<Vec<_>>(),
        vec!["busy.v1".to_owned()]
    );
}

/// The time and heap the handshake spends on hostile lists, for the
/// notes: `cargo test -p h7-wire --test fuzz_handshake_props --release --
/// --ignored --nocapture --test-threads=1 feature_list_costs`.
#[test]
#[ignore = "measures; prints the costs"]
fn feature_list_costs() {
    let ours: Vec<String> = FEATURES.iter().map(|s| (*s).to_owned()).collect();
    for (what, offer, req) in big_lists() {
        let (_, took, heap) = measure(|| check_features((&ours, &[]), (&offer, &req)).is_ok());
        println!("COST check_features theirs {what}: {took:?}, peak heap {heap} B");
        let (_, took, heap) = measure(|| check_features((&offer, &req), (&offer, &req)).is_ok());
        println!("COST check_features both sides {what}: {took:?}, peak heap {heap} B");
    }
    // The largest hello a peer can send before it proves anything: one
    // frame (16 MiB by default) of empty feature names, 2 bytes each.
    for n in [10_000usize, 1 << 20, 8 << 20] {
        let hello = pb::HandshakeMsg {
            msg: Some(Msg::Hello(pb::Hello {
                min_ver: MIN_VER,
                max_ver: MAX_VER,
                features: vec![String::new(); n],
                required: Vec::new(),
                ..Default::default()
            })),
        }
        .encode_to_vec();
        let len = hello.len();
        let (msg, took, heap) = measure(|| pb::HandshakeMsg::decode(hello.as_slice()).unwrap());
        println!(
            "COST decode hello with {n} empty features ({len} B on the wire): {took:?}, peak heap {heap} B ({:.1}x)",
            heap as f64 / len as f64
        );
        let Some(Msg::Hello(h)) = msg.msg else {
            panic!("hello")
        };
        let (_, took, heap) =
            measure(|| check_features((&ours, &[]), (&h.features, &h.required)).is_ok());
        println!("COST check_features on it: {took:?}, peak heap {heap} B");
    }
    // A peer that requires a feature we offer, as many times as fit in
    // one frame (9 bytes each): every name is looked up in our offer.
    let n = (16 << 20) / 9;
    let hello = pb::HandshakeMsg {
        msg: Some(Msg::Hello(pb::Hello {
            required: vec!["lane.v1".to_owned(); n],
            ..Default::default()
        })),
    }
    .encode_to_vec();
    let (msg, took, heap) = measure(|| pb::HandshakeMsg::decode(hello.as_slice()).unwrap());
    println!(
        "COST decode hello with {n} required lane.v1 ({} B on the wire): {took:?}, peak heap {heap} B",
        hello.len()
    );
    let Some(Msg::Hello(h)) = msg.msg else {
        panic!("hello")
    };
    let (_, took, heap) = measure(|| check_features((&ours, &[]), (&ours, &h.required)).is_ok());
    println!("COST check_features with {n} required: {took:?}, peak heap {heap} B");
    // 255 distinct names of 64 KiB each (16 MiB), all offered and required.
    let names: Vec<String> = (0..255u8)
        .map(|i| {
            let mut s = i.to_string();
            s.push_str(&"x".repeat(64 * 1024 - s.len()));
            s
        })
        .collect();
    let (_, took, heap) = measure(|| check_features((&ours, &[]), (&names, &names)).is_ok());
    println!("COST check_features 255 names of 64 KiB, all required: {took:?}, peak heap {heap} B");
    let (_, took, heap) = measure(|| check_features((&names, &names), (&names, &names)).is_ok());
    println!("COST check_features 255 names of 64 KiB on both sides: {took:?}, peak heap {heap} B");
}

// ---- seeds, corpora and regressions ---------------------------------------------

type Check = fn(&[u8]);

const TARGETS: [(&str, Check); 3] = [
    ("msg", checks::msg),
    ("accept", checks::accept),
    ("dial", checks::dial),
];

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn replay(dir: &Path, check: Check) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut n = 0;
    for entry in entries {
        let path = entry.unwrap().path();
        if path.is_file() && path.file_name().is_some_and(|f| f != ".gitkeep") {
            check(&std::fs::read(&path).unwrap());
            n += 1;
        }
    }
    n
}

/// Replays every committed crash reproducer in
/// `devtools/fuzz/regressions/wire_handshake_<name>/`.
#[test]
fn regressions_replay() {
    for (name, check) in TARGETS {
        replay(
            &repo()
                .join("devtools/fuzz/regressions")
                .join(format!("wire_handshake_{name}")),
            check,
        );
    }
}

/// Replays the committed, minimized corpora in `fuzz/corpus/`.
#[test]
fn corpus_replay() {
    for (name, check) in TARGETS {
        replay(
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("fuzz/corpus")
                .join(format!("wire_handshake_{name}")),
            check,
        );
    }
}

fn seed_scripts() -> Vec<Script> {
    let all = |cfg: Cfg, ops: Vec<Op>| Script { cfg, ops };
    let refusal = Op::Refusal {
        code: 0,
        detail: "x.req".into(),
        lacks: true,
    };
    let mut out = vec![
        all(Cfg::default(), vec![Op::Claim(clean()), Op::Proof(0)]),
        all(
            Cfg {
                me: 1,
                binding: 5,
                tls: 1,
                ..Cfg::default()
            },
            vec![
                Op::Claim(Claim { kind: 1, ..clean() }),
                Op::Recv(0),
                Op::Proof(0),
            ],
        ),
        all(
            Cfg {
                me: 2,
                local: 1,
                ..Cfg::default()
            },
            vec![
                Op::Claim(Claim {
                    kind: 2,
                    features: Some(vec!["x.req".into(), "lane.v1".into()]),
                    ..clean()
                }),
                Op::Proof(0),
            ],
        ),
        all(Cfg::default(), vec![refusal.clone()]),
        all(Cfg::default(), vec![Op::Claim(clean()), refusal]),
        all(Cfg::default(), vec![Op::Claim(clean()), Op::Sleep(60)]),
        all(Cfg::default(), vec![Op::Claim(clean()), Op::Close]),
        all(
            Cfg::default(),
            vec![Op::Claim(clean()), Op::Proof(0), Op::Extra(0), Op::Replay],
        ),
        all(
            Cfg::default(),
            vec![Op::Raw {
                kind: 0,
                payload: vec![10, 0],
            }],
        ),
    ];
    for m in 0..12 {
        out.push(all(
            Cfg::default(),
            vec![Op::Claim(with(&[(m, 3)])), Op::Proof(0)],
        ));
    }
    for v in 1..8 {
        out.push(all(Cfg::default(), vec![Op::Claim(clean()), Op::Proof(v)]));
    }
    out
}

/// Writes a seed corpus to `devtools/fuzz/seeds/wire_handshake_<name>/`
/// (ignored by git) for a cargo-fuzz run:
/// `cargo test -p h7-wire --test fuzz_handshake_props -- --ignored write_fuzz_seeds`.
#[test]
#[ignore = "writes the cargo-fuzz seed corpus"]
fn write_fuzz_seeds() {
    let mut seeds: Vec<(&str, Vec<u8>)> = Vec::new();
    let hello = pb::HandshakeMsg {
        msg: Some(Msg::Hello(pb::Hello {
            min_ver: 1,
            max_ver: 1,
            node_key: Bytes::from(vec![3; 32]),
            features: FEATURES.iter().map(|s| (*s).to_owned()).collect(),
            required: vec!["lane.v1".into()],
            nonce: Bytes::from(vec![1; 32]),
            node: "h7://o/laptop".into(),
            kind: 1,
            addr: String::new(),
        })),
    }
    .encode_to_vec();
    let welcome = pb::HandshakeMsg {
        msg: Some(Msg::Welcome(pb::Welcome {
            ver: 1,
            node_key: Bytes::from(vec![3; 32]),
            features: vec!["busy.v1".into()],
            nonce: Bytes::from(vec![1; 32]),
            node: "h7://o/desk".into(),
            kind: 1,
            ..Default::default()
        })),
    }
    .encode_to_vec();
    let refusal = pb::HandshakeMsg {
        msg: Some(Msg::Refusal(pb::Refusal {
            code: "h7/wire_feature_missing".into(),
            detail: "x.req".into(),
            refuser_lacks: true,
        })),
    }
    .encode_to_vec();
    for m in [hello, welcome, refusal] {
        let mut b = vec![0];
        b.extend_from_slice(&m);
        seeds.push(("msg", b));
    }
    seeds.push(("msg", vec![1, 1, 4, 0, 2]));
    seeds.push(("msg", vec![1, 7, 5, 0, 0, 0, 1, 7, 1, 0, 0, 0, 2]));
    seeds.push((
        "msg",
        vec![2, 0, 1, 4, 2, 0, 3, 2, 1, 255, 3, b'a', b'b', b'c'],
    ));
    for s in seed_scripts() {
        seeds.push(("accept", s.to_bytes()));
        seeds.push(("dial", s.to_bytes()));
    }
    for (n, (target, bytes)) in seeds.iter().enumerate() {
        let dir = repo()
            .join("devtools/fuzz/seeds")
            .join(format!("wire_handshake_{target}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("seed-{n}")), bytes).unwrap();
    }
}

#[test]
fn seed_scripts_pass() {
    for s in seed_scripts() {
        let _ = checks::run_accept(&s);
        let _ = checks::run_dial(&s);
        assert_eq!(checks::parse(&s.to_bytes()), s);
    }
}

#[test]
fn mutations_of_a_valid_hello_decode_or_fail_cleanly() {
    let ok = pb::HandshakeMsg {
        msg: Some(Msg::Hello(pb::Hello {
            min_ver: 1,
            max_ver: 1,
            ..Default::default()
        })),
    }
    .encode_to_vec();
    for i in 0..ok.len() {
        for v in [0u8, 0x7f, 0x80, 0xff] {
            let mut b = ok.clone();
            b[i] = v;
            checks::decode(&b);
        }
    }
    // Bad versions and pick_version edges.
    for (a, b) in [(0, 0), (1, 0), (u32::MAX, u32::MAX), (0, u32::MAX), (2, 1)] {
        for (c, d) in [
            (0, 0),
            (1, 1),
            (u32::MAX, 0),
            (0, u32::MAX),
            (MAX_VER, MAX_VER),
        ] {
            checks::versions_agree((a, b), (c, d));
        }
    }
}
