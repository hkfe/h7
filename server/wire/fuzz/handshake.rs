//! Fuzz checks for the ProtoWire handshake messages (`link.proto`, spec
//! 5), shared by the cargo-fuzz target `wire_handshake_msg`
//! (`devtools/fuzz/fuzz_targets/`) and by the proptest mirror
//! `tests/fuzz_handshake_props.rs`, which also replays the committed
//! corpus and regressions.
//!
//! `pb::HandshakeMsg::decode` must never panic on hostile bytes, and
//! whatever it accepts must re-encode to bytes that decode to the same
//! message and encode the same again: the handshake signs the exact bytes
//! it received, so the encoding a peer sees must be stable. The checks
//! of `pick_version`, `check_features` and the scripted
//! `accept_handshake`/`dial_handshake` runs join this file with Plan 3
//! Task 9.

#![allow(dead_code, clippy::expect_used, clippy::unwrap_used)]

use h7_wire::pb;
use prost::Message;

/// The `wire_handshake_msg` target.
pub fn msg(data: &[u8]) {
    decode(data);
}

/// `pb::HandshakeMsg::decode` on raw bytes.
pub fn decode(data: &[u8]) {
    let Ok(m) = pb::HandshakeMsg::decode(data) else {
        return;
    };
    let bytes = m.encode_to_vec();
    let again = pb::HandshakeMsg::decode(bytes.as_slice()).expect("a re-encoded message decodes");
    assert_eq!(again, m, "HandshakeMsg round trip");
    assert_eq!(
        again.encode_to_vec(),
        bytes,
        "HandshakeMsg encoding is stable"
    );
}
