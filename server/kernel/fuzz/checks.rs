//! Fuzz checks for every h7-kernel decoder, parser and validator, shared
//! by the cargo-fuzz targets (`fuzz/fuzz_targets/`) and the proptest
//! fuzz tests (`tests/fuzz_props.rs`). Each check takes untrusted bytes,
//! must never panic on them, and asserts the decoder's contract on
//! whatever it accepts: re-encoding round-trips, text forms are canonical
//! and the accepted set matches an independent reference.

use bytes::Bytes;
use h7_kernel::{
    AddrPattern, Address, ChainError, ChainHead, Envelope, Grant, Hash, Kind, LogEntry, MsgId,
    MsgIdGen, PatternError, WorkspaceRef, entry_hash, genesis_hash, verify_chain,
};

/// Lossless when the bytes are UTF-8; otherwise lossy, so every input
/// still reaches the text parsers.
fn text(data: &[u8]) -> String {
    String::from_utf8_lossy(data).into_owned()
}

/// Splits `data` at the first `n - 1` newlines into `n` parts (the last
/// part keeps any further newlines; missing parts are empty).
fn parts<const N: usize>(data: &[u8]) -> [String; N] {
    let s = text(data);
    let mut out: [String; N] = std::array::from_fn(|_| String::new());
    for (slot, part) in out.iter_mut().zip(s.splitn(N, '\n')) {
        *slot = part.to_owned();
    }
    out
}

// ---- protobuf ----------------------------------------------------------

/// `Envelope::decode` on arbitrary bytes.
pub fn envelope_proto(data: &[u8]) {
    if let Ok(e) = Envelope::decode(data) {
        envelope_invariants(&e);
    }
}

fn envelope_invariants(e: &Envelope) {
    let bytes = e.encode_to_vec();
    let again = Envelope::decode(&bytes).expect("an encoded envelope decodes");
    assert_eq!(&again, e, "protobuf round trip");
    assert_eq!(again.encode_to_vec(), bytes, "protobuf encoding is stable");

    let json = e.to_canonical_json();
    let from_json = Envelope::from_canonical_json(&json).expect("canonical JSON decodes");
    assert_eq!(&from_json, e, "canonical JSON round trip");
    assert_eq!(
        from_json.to_canonical_json(),
        json,
        "canonical JSON is stable"
    );

    assert_eq!(e.from.to_string().parse::<Address>().as_ref(), Ok(&e.from));
    assert_eq!(e.to.to_string().parse::<Address>().as_ref(), Ok(&e.to));
    assert_eq!(Kind::from_name(e.kind.as_str()), Some(e.kind));

    // A grant token never reaches Debug output.
    let debug = format!("{e:?}");
    if let Grant::Token(token) = &e.grant
        && !token.is_empty()
    {
        assert!(
            !format!("{:?}", e.grant).contains(&format!("{token:?}")),
            "Debug printed a grant token"
        );
        assert!(debug.contains("bytes, blake3 "), "Debug hides the token");
    }
}

/// `LogEntry::decode` and `verify_chain` on arbitrary bytes.
pub fn log_entry_proto(data: &[u8]) {
    // verify_chain must not panic, whatever the head and the bytes.
    for head in [
        ChainHead {
            seq: 0,
            hash: Hash::ZERO,
        },
        ChainHead {
            seq: u64::MAX,
            hash: Hash::ZERO,
        },
    ] {
        let _ = verify_chain(head, &[data]);
        let _ = verify_chain(head, &[data, data]);
    }

    let Ok(e) = LogEntry::decode(data) else {
        assert!(matches!(
            verify_chain(ChainHead::genesis(&thread()), &[data]),
            Err(ChainError::Decode { index: 0, .. })
        ));
        return;
    };
    log_entry_invariants(&e);

    // The entry continues exactly the head it names, hashing the bytes as
    // stored (not a re-encoding).
    match e.seq.checked_sub(1) {
        Some(prev) => {
            let head = ChainHead {
                seq: prev,
                hash: e.prev_hash,
            };
            let next = verify_chain(head, &[data]).expect("the entry continues its own head");
            assert_eq!(
                next,
                ChainHead {
                    seq: e.seq,
                    hash: entry_hash(data)
                }
            );
            // Any other seq or prev hash is refused.
            let wrong_seq = ChainHead {
                seq: prev.wrapping_add(1),
                hash: e.prev_hash,
            };
            assert!(verify_chain(wrong_seq, &[data]).is_err());
            let mut flipped = e.prev_hash;
            flipped.0[0] ^= 1;
            let wrong_hash = ChainHead {
                seq: prev,
                hash: flipped,
            };
            assert!(matches!(
                verify_chain(wrong_hash, &[data]),
                Err(ChainError::PrevHash { .. })
            ));
            // An entry never links to itself.
            assert!(verify_chain(head, &[data, data]).is_err());
        }
        None => assert!(matches!(
            verify_chain(
                ChainHead {
                    seq: 0,
                    hash: e.prev_hash
                },
                &[data]
            ),
            Err(ChainError::Seq {
                expected: 1,
                got: 0
            })
        )),
    }
}

fn thread() -> Address {
    Address::new("o", "n")
        .and_then(|a| a.child("thread", "1"))
        .expect("a valid thread address")
}

fn log_entry_invariants(e: &LogEntry) {
    let bytes = e.encode_to_vec();
    let again = LogEntry::decode(&bytes).expect("an encoded entry decodes");
    assert_eq!(&again, e, "protobuf round trip");
    assert_eq!(again.encode_to_vec(), bytes, "protobuf encoding is stable");

    let json = e.to_canonical_json();
    let from_json = LogEntry::from_canonical_json(&json).expect("canonical JSON decodes");
    assert_eq!(&from_json, e, "canonical JSON round trip");
    assert_eq!(
        from_json.to_canonical_json(),
        json,
        "canonical JSON is stable"
    );

    assert_eq!(
        e.actor.to_string().parse::<Address>().as_ref(),
        Ok(&e.actor)
    );
    let _ = genesis_hash(&e.actor);
}

// ---- canonical JSON ----------------------------------------------------

/// What an accepted canonical JSON document may differ in from the
/// canonical output: only whitespace and key order. Anything else (an
/// alternative number, hex or grant form) is a second encoding.
fn same_json(input: &str, canonical: &str) {
    let a: serde_json::Value = serde_json::from_str(input).expect("accepted input is JSON");
    let b: serde_json::Value = serde_json::from_str(canonical).expect("canonical output is JSON");
    assert_eq!(a, b, "accepted JSON differs from its canonical form");
}

/// `Envelope::from_canonical_json` on arbitrary text.
pub fn envelope_json(data: &[u8]) {
    let s = text(data);
    if let Ok(e) = Envelope::from_canonical_json(&s) {
        same_json(&s, &e.to_canonical_json());
        envelope_invariants(&e);
    }
}

/// `LogEntry::from_canonical_json` on arbitrary text.
pub fn log_entry_json(data: &[u8]) {
    let s = text(data);
    if let Ok(e) = LogEntry::from_canonical_json(&s) {
        same_json(&s, &e.to_canonical_json());
        log_entry_invariants(&e);
    }
}

// ---- addresses ---------------------------------------------------------

/// `Address::from_str` (and its serde form) on arbitrary text.
pub fn address_text(data: &[u8]) {
    let s = text(data);
    let parsed = s.parse::<Address>();
    let via_serde = serde_json::from_value::<Address>(serde_json::Value::String(s.clone()));
    assert_eq!(
        parsed.is_ok(),
        via_serde.is_ok(),
        "serde agrees with FromStr"
    );
    if let Ok(a) = parsed {
        assert_eq!(a.to_string(), s, "an accepted address is canonical");
        address_invariants(&a);
    }
}

fn address_invariants(a: &Address) {
    // Rebuilding from the parts gives the same address.
    let mut rebuilt = Address::new(a.owner(), a.node()).expect("owner and node are valid");
    for (kind, id) in a.pairs() {
        assert_ne!(kind, "node", "no address has the kind node");
        rebuilt = rebuilt.child(kind, id).expect("each pair is valid");
    }
    assert_eq!(&rebuilt, a);
    assert_eq!(a.depth(), a.pairs().len());
    assert_eq!(a.segments().count(), 2 * a.depth());
    assert_eq!(a.is_node(), a.depth() == 0);
    assert!(a.is_within(&a.node_address()));
    assert!(a.is_within(a));

    let exact = AddrPattern::exact(a);
    let subtree = AddrPattern::subtree(a);
    assert!(exact.matches(a));
    assert!(subtree.matches(a));
    assert_eq!(
        exact.to_string().parse::<AddrPattern>().as_ref(),
        Ok(&exact)
    );
    assert_eq!(
        subtree.to_string().parse::<AddrPattern>().as_ref(),
        Ok(&subtree)
    );

    // Every ancestor, for addresses shallow enough to keep this cheap.
    let mut up = if a.depth() <= 64 { a.parent() } else { None };
    while let Some(parent) = up {
        assert!(a.is_within(&parent));
        assert!(!parent.is_within(a));
        assert!(subtree_of(&parent).matches(a));
        assert!(!exact.matches(&parent));
        up = parent.parent();
    }
}

fn subtree_of(a: &Address) -> AddrPattern {
    AddrPattern::subtree(a)
}

// ---- patterns ----------------------------------------------------------

/// `AddrPattern::from_str` and `AddrPattern::parse` on arbitrary text,
/// and `matches` against a reference matcher. The input is
/// `pattern \n address \n base`.
pub fn pattern_text(data: &[u8]) {
    let [pat, addr, base] = parts::<3>(data);

    if let Ok(p) = pat.parse::<AddrPattern>() {
        assert_eq!(p.to_string(), pat, "an accepted pattern is canonical");
    }
    satisfiable_iff_accepted(&pat);

    let base = base
        .parse::<Address>()
        .unwrap_or_else(|_| Address::new("me", "here").expect("a valid base"));
    if let Ok(p) = AddrPattern::parse(&pat, &base) {
        let text = p.to_string();
        assert_eq!(
            text.parse::<AddrPattern>().as_ref(),
            Ok(&p),
            "resolved patterns round-trip"
        );
        if !pat.starts_with(h7_kernel::SCHEME) {
            // A short form is sugar for an absolute pattern on the base.
            let absolute = match pat.strip_prefix("node/") {
                Some(rest) => format!("h7://{}/{rest}", base.owner()),
                None => format!("h7://{}/{}/{pat}", base.owner(), base.node()),
            };
            assert_eq!(absolute.parse::<AddrPattern>().as_ref(), Ok(&p));
        }
        if let Ok(a) = addr.parse::<Address>() {
            assert_eq!(
                p.matches(&a),
                reference_matches(&text, &a),
                "matches {text} {a}"
            );
        }
    }
}

/// A reference `matches`, written from the spec over the pattern's text:
/// owner and node are a literal or `*`, and the path is a glob where `*`
/// is one segment and `**` zero or more.
fn reference_matches(pattern: &str, addr: &Address) -> bool {
    let Some(rest) = pattern.strip_prefix(h7_kernel::SCHEME) else {
        return false;
    };
    let segs: Vec<&str> = rest.split('/').collect();
    let one = |p: &str, s: &str| p == "*" || p == s;
    if segs.len() < 2 || !one(segs[0], addr.owner()) || !one(segs[1], addr.node()) {
        return false;
    }
    let path: Vec<&str> = addr.segments().collect();
    glob_ref(&segs[2..], &path)
}

fn glob_ref(pattern: &[&str], segs: &[&str]) -> bool {
    // Plain recursion over (pattern, segments) suffixes, memoized so many
    // `**` against a deep address stay polynomial.
    fn go(
        pattern: &[&str],
        segs: &[&str],
        i: usize,
        j: usize,
        memo: &mut [Option<bool>],
    ) -> bool {
        let key = i * (segs.len() + 1) + j;
        if let Some(known) = memo[key] {
            return known;
        }
        let result = match pattern.get(i) {
            None => j == segs.len(),
            Some(&"**") => (j..=segs.len()).any(|k| go(pattern, segs, i + 1, k, memo)),
            Some(&p) => match segs.get(j) {
                Some(&s) => (p == "*" || p == s) && go(pattern, segs, i + 1, j + 1, memo),
                None => false,
            },
        };
        memo[key] = Some(result);
        result
    }
    let mut memo = vec![None; (pattern.len() + 1) * (segs.len() + 1)];
    go(pattern, segs, 0, 0, &mut memo)
}

/// Most `**` segments the brute-force witness search tries (2^n cases).
const MAX_MANY: usize = 10;

/// The pattern parser refuses a well-formed absolute pattern as
/// `OddPath` or `NodeKind` exactly when no address can match it, and an
/// accepted pattern matches the witness the search finds.
fn satisfiable_iff_accepted(pat: &str) {
    let Some(rest) = pat.strip_prefix(h7_kernel::SCHEME) else {
        return;
    };
    let segs: Vec<&str> = rest.split('/').collect();
    if segs.len() < 2 {
        return;
    }
    let path = &segs[2..];
    let manys = path.iter().filter(|s| **s == "**").count();
    if manys > MAX_MANY {
        return;
    }
    let result = pat.parse::<AddrPattern>();
    let well_formed = match &result {
        Ok(_) => true,
        Err(PatternError::OddPath | PatternError::NodeKind) => true,
        Err(_) => false,
    };
    if !well_formed {
        return;
    }
    let witness = find_witness(segs[0], segs[1], path);
    match (&result, witness) {
        (Ok(p), Some(a)) => assert!(p.matches(&a), "{pat} must match its witness {a}"),
        (Ok(_), None) => panic!("{pat} was accepted but no address can match it"),
        (Err(e), Some(a)) => panic!("{pat} was refused ({e}) but matches {a}"),
        (Err(_), None) => {}
    }
}

/// An address the pattern matches, if any: `*` becomes `x` and each `**`
/// zero or one `x`. Parity is all that matters for where kinds fall, so
/// trying 0 or 1 per `**` covers every case.
fn find_witness(owner: &str, node: &str, path: &[&str]) -> Option<Address> {
    let fill = |s: &str| {
        if s == "*" {
            "x".to_owned()
        } else {
            s.to_owned()
        }
    };
    let manys = path.iter().filter(|s| **s == "**").count();
    for mask in 0u32..(1 << manys) {
        let mut out = Vec::new();
        let mut bit = 0;
        for seg in path {
            if *seg == "**" {
                if mask & (1 << bit) != 0 {
                    out.push("x".to_owned());
                }
                bit += 1;
            } else {
                out.push(fill(seg));
            }
        }
        let mut text = format!("h7://{}/{}", fill(owner), fill(node));
        for seg in &out {
            text.push('/');
            text.push_str(seg);
        }
        if let Ok(a) = text.parse::<Address>() {
            return Some(a);
        }
    }
    None
}

// ---- workspace handles -------------------------------------------------

/// `WorkspaceRef::from_str` on arbitrary text.
pub fn workspace_text(data: &[u8]) {
    let s = text(data);
    if let Ok(w) = s.parse::<WorkspaceRef>() {
        assert_eq!(w.to_string(), s, "an accepted handle is canonical");
        let rebuilt = WorkspaceRef::new(w.owner(), w.node(), w.name(), w.rev())
            .expect("the parts of a handle are valid");
        assert_eq!(rebuilt, w);
        assert_eq!(w.latest().rev(), None);
        let at = w.at_rev("r1").expect("r1 is a valid rev");
        assert_eq!(at.to_string().parse::<WorkspaceRef>().as_ref(), Ok(&at));
    }
}

// ---- ids, hashes and kind names ----------------------------------------

/// `MsgId`, `Hash` and `Kind` text and byte forms on arbitrary input.
pub fn id_text(data: &[u8]) {
    let s = text(data);
    if let Ok(id) = s.parse::<MsgId>() {
        assert_eq!(id.to_string(), s, "an accepted id is canonical");
        assert_eq!(MsgId::from_bytes(id.to_bytes()), id);
    }
    if let Ok(hash) = s.parse::<Hash>() {
        assert_eq!(hash.to_string(), s, "an accepted hash is canonical");
    }
    if let Some(kind) = Kind::from_name(&s) {
        assert_eq!(kind.as_str(), s);
    }
    match MsgId::from_slice(data) {
        Ok(id) => assert_eq!(id.to_bytes().as_slice(), data),
        Err(_) => assert_ne!(data.len(), 16),
    }
    match Hash::from_slice(data) {
        Ok(hash) => assert_eq!(hash.as_bytes().as_slice(), data),
        Err(_) => assert_ne!(data.len(), 32),
    }
    let _ = Bytes::copy_from_slice(data);
}

// ---- message id generator ----------------------------------------------

/// `MsgIdGen::next_at` over a clock driven by the input: jumps, stalls
/// and steps back. Ids from one generator must strictly increase.
pub fn msgid_gen(data: &[u8]) {
    let generator = MsgIdGen::new();
    let mut clock: u64 = 1_766_620_800_000; // 2025-12-25
    let mut last: Option<MsgId> = None;
    for chunk in data.chunks(9) {
        let op = chunk[0];
        let mut raw = [0u8; 8];
        raw[..chunk.len() - 1].copy_from_slice(&chunk[1..]);
        let value = u64::from_le_bytes(raw);
        clock = match op % 6 {
            0 => clock,                                    // stall
            1 => clock.saturating_add(value % 1_000),      // small step forward
            2 => clock.saturating_sub(value % 1_000),      // small step back
            3 => clock.saturating_sub(value % 86_400_000), // up to a day back
            4 => clock.saturating_add(value % 86_400_000), // up to a day forward
            _ => value,                                    // anything at all
        };
        let repeats = 1 + usize::from(op / 6 % 4);
        for _ in 0..repeats {
            let id = generator.next_at(clock);
            assert!(!id.is_nil());
            assert_eq!((id.as_u128() >> 76) & 0xf, 7, "UUID version 7");
            if let Some(prev) = last {
                assert!(
                    id > prev,
                    "ids must strictly increase: {prev} then {id} at {clock}"
                );
            }
            last = Some(id);
        }
    }
}
