//! The integration tests of h7-wire, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

mod codec_props;
mod conformance;
mod dedupe_props;
mod delivery_props;
mod frame;
mod fuzz_codec_props;
mod fuzz_frame_props;
mod golden_sdk;
mod handshake;
mod inbox;
mod json;
mod link;
mod mem;
mod mesh;
mod node;
mod outbox;
mod pipe;
mod quic;
mod shuttle_models;
mod transport_contract;
mod ws;
