//! The test mesh (spec 18): nodes on one box over loopback QUIC, full mesh.
//! Heavy, so nightly only (`--run-ignored all`); layer 1 keeps the
//! two-endpoint QUIC contract in `quic.rs` and `transport_contract.rs`. No
//! deadlines: a hang shows as the job timeout.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use bytes::{Buf, BufMut, Bytes, BytesMut};
use h7_identity::{KeyKind, Keypair};
use h7_kernel::{
    Address, ChainHead, Envelope, Kind, LogEntry, entry_hash, genesis_hash, verify_chain,
};
use h7_wire::testing::{Collect, Mesh, check_lanes, numbered, send_counting_busy, send_retrying};
use h7_wire::transport::quic::QuicTransport;
use h7_wire::{NodeConfig, Peer, WireConfig, WireNode};

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

#[tokio::test]
#[ignore = "nightly"]
async fn three_nodes_exchange_envelopes_in_order() {
    let mesh = Mesh::start(3).await.unwrap();
    let per_lane = 300u32;
    let mut feeders = Vec::new();
    for (i, src) in mesh.nodes.iter().enumerate() {
        for (j, dst) in mesh.nodes.iter().enumerate() {
            if i == j {
                continue;
            }
            for lane in 1..=2 {
                let wire = src.wire.clone();
                let from = src.addr.child("thread", &lane.to_string()).unwrap();
                let to = dst.addr.child("svc", "sink").unwrap();
                feeders.push(tokio::spawn(async move {
                    for seq in 0..per_lane {
                        send_retrying(&wire, numbered(&from, &to, seq))
                            .await
                            .unwrap();
                    }
                }));
            }
        }
    }
    for f in feeders {
        f.await.unwrap();
    }
    // Two senders x two lanes x per_lane into each node.
    let want = 4 * per_lane as usize;
    for n in &mesh.nodes {
        let got = n.inbox.wait_until(want).await;
        assert_eq!(
            check_lanes(&got),
            want,
            "{} got every envelope once",
            n.addr
        );
    }
    mesh.shutdown().await;
}

#[tokio::test]
#[ignore = "nightly"]
async fn a_slow_receiver_gets_busy_and_nothing_is_lost() {
    // Small queues so both kinds of busy happen: `send` answers `Busy` when
    // the link's queue is full, and the full mailbox refuses deliveries.
    let wire = WireConfig {
        submit_buffer: 8,
        lane_window: 4,
        ..WireConfig::default()
    };
    let mesh = Mesh::start_with(2, wire, |i| {
        if i == 1 {
            Collect::with_cap(8)
        } else {
            Collect::new()
        }
    })
    .await
    .unwrap();
    let (src, dst) = (&mesh.nodes[0], &mesh.nodes[1]);
    let from = src.addr.child("thread", "1").unwrap();
    let to = dst.addr.child("svc", "slow").unwrap();
    let wire = src.wire.clone();
    let feeder = tokio::spawn(async move {
        let mut busy = 0u32;
        for seq in 0..200 {
            busy += send_counting_busy(&wire, numbered(&from, &to, seq))
                .await
                .unwrap();
        }
        busy
    });
    // The mailbox fills (8), and the credit window (4) lets a 9th arrive
    // while it is full: that one is refused.
    dst.inbox.wait_until(8).await;
    dst.inbox.wait_refused(1).await;
    let mut all = Vec::new();
    while all.len() < 200 {
        dst.inbox.wait_until(1).await;
        all.extend(dst.inbox.take());
    }
    let busy = feeder.await.unwrap();
    assert_eq!(check_lanes(&all), 200);
    assert!(dst.inbox.refusals() > 0, "the full mailbox answered busy");
    assert!(busy > 0, "the full link queue answered Busy to send");
    mesh.shutdown().await;
}

#[tokio::test]
#[ignore = "nightly"]
async fn a_severed_link_resends_without_loss_or_duplicates() {
    // Node 1 holds 300 and then refuses, so the lane is stalled with
    // envelopes unacked or refused when the link is severed.
    let mesh = Mesh::start_with(2, WireConfig::default(), |i| {
        if i == 1 {
            Collect::with_cap(300)
        } else {
            Collect::new()
        }
    })
    .await
    .unwrap();
    let (src, dst) = (&mesh.nodes[0], &mesh.nodes[1]);
    let from = src.addr.child("thread", "1").unwrap();
    let to = dst.addr.child("svc", "sink").unwrap();
    let wire = src.wire.clone();
    let (feed_from, feed_to) = (from.clone(), to.clone());
    let feeder = tokio::spawn(async move {
        for seq in 0..1000 {
            send_retrying(&wire, numbered(&feed_from, &feed_to, seq))
                .await
                .unwrap();
        }
    });
    dst.inbox.wait_until(300).await;
    dst.inbox.wait_refused(1).await;
    assert!(
        src.wire.sever(&dst.addr),
        "node 0 dialed node 1, so it redials"
    );
    let mut all = Vec::new();
    while all.len() < 1000 {
        dst.inbox.wait_until(1).await;
        all.extend(dst.inbox.take());
    }
    feeder.await.unwrap();
    // One more after the resend: the new connection carries traffic.
    send_retrying(&src.wire, numbered(&from, &to, 1000))
        .await
        .unwrap();
    while all.len() < 1001 {
        dst.inbox.wait_until(1).await;
        all.extend(dst.inbox.take());
    }
    assert_eq!(check_lanes(&all), 1001);
    mesh.shutdown().await;
}

#[tokio::test]
#[ignore = "nightly"]
async fn a_missing_required_feature_is_refused_with_a_code_both_ways() {
    let mesh = Mesh::start(1).await.unwrap();
    let key = Arc::new(Keypair::generate(KeyKind::Node).unwrap());
    let mut cfg = NodeConfig::new(
        a("h7://mesh/strict"),
        key.clone(),
        Arc::new(|_: &Peer| true),
    );
    cfg.features.push("mesh.required".into());
    cfg.required.push("mesh.required".into());
    let strict = WireNode::new(cfg, Collect::new());
    strict.add_transport(Arc::new(QuicTransport::new(&key, 1 << 20).unwrap()));
    let strict_ep = strict.listen("quic:127.0.0.1:0").await.unwrap();
    let n0 = &mesh.nodes[0];
    // n0 dials: strict (the acceptor) refuses the hello with the code.
    assert_eq!(
        n0.wire.connect(&strict_ep).await.unwrap_err().code(),
        "h7/wire_feature_missing"
    );
    // strict dials: it finds n0 lacks the feature in the welcome and fails
    // locally.
    assert_eq!(
        strict.connect(&n0.endpoint).await.unwrap_err().code(),
        "h7/wire_feature_missing"
    );
    assert!(n0.wire.peers().is_empty(), "no link came up");
    strict.shutdown().await;
    mesh.shutdown().await;
}

/// A 200-entry hash-chained log of `thread`, as stored (the exact bytes).
fn log(thread: &Address) -> Vec<Bytes> {
    let mut stored = Vec::new();
    let mut prev = genesis_hash(thread);
    for seq in 1..=200u64 {
        let e = LogEntry {
            seq,
            prev_hash: prev,
            time_ms: 1_700_000_000_000 + seq,
            cause: None,
            actor: thread.clone(),
            kind: "user_message".into(),
            taint: 0,
            payload: Bytes::from(format!("entry {seq}")),
        };
        let bytes = Bytes::from(e.encode_to_vec());
        prev = entry_hash(&bytes);
        stored.push(bytes);
    }
    stored
}

#[tokio::test]
#[ignore = "nightly"]
async fn catch_up_streams_only_the_missing_entries() {
    let mesh = Mesh::start(2).await.unwrap();
    let (owner, reader) = (&mesh.nodes[0], &mesh.nodes[1]);
    let thread = owner.addr.child("thread", "42").unwrap();
    let stored = log(&thread);
    let client = reader.addr.child("client", "c1").unwrap();
    let head = ChainHead {
        seq: 50,
        hash: entry_hash(&stored[49]),
    };

    // Reader: "I have up to #50 with hash h".
    let mut ask = BytesMut::new();
    ask.put_u64(head.seq);
    ask.put_slice(head.hash.as_bytes());
    let call = Envelope::new(Kind::Call, client.clone(), thread.clone(), ask.freeze());
    send_retrying(&reader.wire, call.clone()).await.unwrap();

    // Owner: answers with stream_open, one chunk per missing entry, stream_close.
    let got = owner.inbox.wait_until(1).await;
    let req = &got[0];
    assert_eq!(req.id, call.id);
    let mut body = req.payload.clone();
    let have = usize::try_from(body.get_u64()).unwrap();
    assert_eq!(&body[..], entry_hash(&stored[have - 1]).as_bytes());
    let missing = &stored[have..];
    let open = Envelope::new(
        Kind::StreamOpen,
        thread.clone(),
        client.clone(),
        Bytes::copy_from_slice(&(missing.len() as u64).to_be_bytes()),
    )
    .caused_by(req.id);
    let stream = open.id;
    send_retrying(&owner.wire, open).await.unwrap();
    for bytes in missing {
        let chunk = Envelope::new(
            Kind::StreamChunk,
            thread.clone(),
            client.clone(),
            bytes.clone(),
        )
        .caused_by(stream);
        send_retrying(&owner.wire, chunk).await.unwrap();
    }
    let close = Envelope::new(
        Kind::StreamClose,
        thread.clone(),
        client.clone(),
        Bytes::new(),
    )
    .caused_by(stream);
    send_retrying(&owner.wire, close).await.unwrap();

    // Reader: only the missing entries came, and the chain continues from #50.
    let got = reader.inbox.wait_until(missing.len() + 2).await;
    assert_eq!(got.len(), 152, "open, 150 chunks, close; nothing else");
    assert_eq!(got[0].kind, Kind::StreamOpen);
    assert_eq!(got[0].cause, Some(call.id));
    assert_eq!(got[151].kind, Kind::StreamClose);
    assert_eq!(got[151].cause, Some(stream));
    let chunks = &got[1..151];
    for chunk in chunks {
        assert_eq!(chunk.kind, Kind::StreamChunk);
        assert_eq!(chunk.cause, Some(stream));
    }
    let payloads: Vec<&[u8]> = chunks.iter().map(|c| c.payload.as_ref()).collect();
    assert_eq!(LogEntry::decode(payloads[0]).unwrap().seq, 51);
    let end = verify_chain(head, &payloads).unwrap();
    assert_eq!(
        end,
        ChainHead {
            seq: 200,
            hash: entry_hash(&stored[199]),
        }
    );
    mesh.shutdown().await;
}
