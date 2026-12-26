//! The kernel's boundary contracts run against its own fakes (and the
//! default notice sink). h7-store runs the store contract against the real
//! store; h7-warden runs the gate contract against `WardenGate`.

use h7_kernel::letter::{Body, Letter};
use h7_kernel::notice::TracingNotices;
use h7_kernel::testing::{
    a, fake_gate, fake_gate_refusing, fake_notices, gate_contract, notice_sink_contract,
};
use h7_kernel::{Envelope, Grant, Kind, MsgId};

h7_kernel::actor_store_contract!(h7_kernel::testing::fake_store());

/// A wire letter with every header field set.
fn letter() -> Letter {
    let mut l = Envelope::new(
        Kind::Call,
        a("h7://t/n/client/1"),
        a("h7://t/n/thread/1"),
        Body::wire(vec![1, 2, 3]),
    )
    .caused_by(MsgId::generate());
    l.grant = Grant::Ref(7);
    l
}

#[test]
fn the_fake_gate_passes_the_gate_contract() {
    let admits = fake_gate();
    gate_contract::an_admitted_letter_comes_back_unchanged(&*admits, letter(), None);
    gate_contract::an_admitted_letter_comes_back_unchanged(&*admits, letter(), Some((7, [1; 32])));
    let refuses = fake_gate_refusing([a("h7://t/n/thread/1")]);
    gate_contract::a_refusal_names_a_code_and_a_reason(&*refuses, letter(), None);
    gate_contract::a_refusal_names_a_code_and_a_reason(&*refuses, letter(), Some((7, [1; 32])));
}

#[test]
fn the_notice_sinks_pass_the_notice_sink_contract() {
    let log = fake_notices();
    notice_sink_contract::takes_every_kernel_code(&*log);
    notice_sink_contract::takes_any_detail(&*log);
    notice_sink_contract::takes_every_kernel_code(&TracingNotices);
    notice_sink_contract::takes_any_detail(&TracingNotices);
}
