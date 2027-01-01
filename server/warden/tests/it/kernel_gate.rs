#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 1B Task 10: the kernel's router runs the Warden on every letter and
//! never delivers what it refuses; what actors send through `Ctx` passes it.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use h7_identity::{KeyKind, Keypair, Keyring, Level, Limits, Tools, TrustedIssuers, mint};
use h7_kernel::gate::Gate;
use h7_kernel::store::BoxFuture;
use h7_kernel::testing::{a, fake_store, gate_contract, settle};
use h7_kernel::{
    ActorFault, Address, Behaviour, Body, Ctx, Envelope, Grant, Kernel, KernelConfig, Kind, Letter,
    SendError,
};
use h7_warden::{
    Action, Classify, MemoryAudit, MemoryBudgets, Refusal, StaticWorkspaces, Warden, WardenConfig,
    WardenGate,
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

struct Calls;

impl Classify<Body> for Calls {
    fn action(&self, _env: &Envelope<Body>) -> Action {
        Action::Call
    }
}

/// The same Warden and grant as the envelope tests (`tests/envelope.rs`).
fn warden() -> (Arc<Warden>, Grant, tempfile::TempDir) {
    let home = tempfile::tempdir().unwrap();
    let issuer = Keypair::from_seed(KeyKind::Node, &[1; 32]);
    let node = Keypair::from_seed(KeyKind::Node, &[2; 32]);
    let mut issuers = TrustedIssuers::new();
    issuers.trust(issuer.public());
    let mut keyring = Keyring::open(home.path()).unwrap();
    keyring.add(node.public(), KeyKind::Node, "desk").unwrap();
    let warden = Arc::new(Warden::new(
        issuers,
        keyring,
        Arc::new(StaticWorkspaces::new()),
        Arc::new(MemoryBudgets::new()),
        Arc::new(MemoryAudit::new(64)),
        WardenConfig::default(),
    ));
    let limits = Limits {
        owner: "you".into(),
        tools: Tools::only(["Read"]),
        workspace: None,
        token_budget: None,
        wall_budget_ms: None,
        concurrency: None,
        isolation: Level::I0,
        expires_at: 1_000,
    };
    let grant = Grant::Token(Bytes::from(mint(&issuer, &limits).unwrap().into_bytes()));
    (warden, grant, home)
}

/// A gate on a clock before the grant expires.
fn gate(warden: Arc<Warden>) -> WardenGate<Body> {
    WardenGate::new(warden, Arc::new(Calls)).with_clock(|| 500_000)
}

/// Settles the runtime until `want` events came in, then a little more so
/// extra events would show. Returns what came in, sorted.
async fn collect(rx: &mut UnboundedReceiver<&'static str>, want: usize) -> Vec<&'static str> {
    let mut got = Vec::new();
    for _ in 0..100 {
        while let Ok(e) = rx.try_recv() {
            got.push(e);
        }
        if got.len() >= want {
            break;
        }
        settle().await;
    }
    for _ in 0..20 {
        settle().await;
    }
    while let Ok(e) = rx.try_recv() {
        got.push(e);
    }
    got.sort_unstable();
    got
}

#[test]
fn the_warden_gate_meets_the_gate_contract() {
    let (warden, grant, _home) = warden();
    let gate = gate(warden);
    let (from, to) = (
        a("h7://you/laptop/thread/1"),
        a("h7://you/laptop/svc/files"),
    );
    let granted = Envelope::new(
        Kind::Call,
        from.clone(),
        to.clone(),
        Body::wire(vec![1, 2, 3]),
    )
    .with_grant(grant);
    gate_contract::an_admitted_letter_comes_back_unchanged(&gate, granted, None);
    let ungranted = Envelope::new(Kind::Call, from, to, Body::wire(vec![1, 2, 3]));
    gate_contract::a_refusal_names_a_code_and_a_reason(&gate, ungranted, None);
}

/// Reports every letter it handles.
struct Counter(UnboundedSender<&'static str>);

impl Behaviour for Counter {
    fn start<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        _ctx: &'a Ctx,
        _letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            let _ = self.0.send("hit");
            Ok(())
        })
    }
}

#[tokio::test(start_paused = true)]
async fn the_router_never_delivers_what_the_warden_refuses() {
    let (warden, grant, _home) = warden();
    let gate: Arc<dyn Gate<Body>> = Arc::new(gate(warden));
    let k = Kernel::start(KernelConfig::new(fake_store(), gate)).unwrap();
    let (tx, mut rx) = unbounded_channel();
    k.register(
        "h7://you/laptop/svc/*".parse().unwrap(),
        Arc::new(move |_: &Address| Box::new(Counter(tx.clone())) as Box<dyn Behaviour>),
    );
    let (from, to) = (
        a("h7://you/laptop/thread/1"),
        a("h7://you/laptop/svc/files"),
    );

    let no_grant = Envelope::new(Kind::Call, from.clone(), to.clone(), Body::local(()));
    let err = k.router().send(no_grant).unwrap_err();
    let SendError::Refused { code, .. } = err else {
        panic!("expected a refusal, got {err}")
    };
    assert_eq!(code, Refusal::GrantMissing.code());
    assert_eq!(k.stats().live, 0, "the refused letter woke nothing");

    let granted = Envelope::new(Kind::Call, from, to, Body::local(())).with_grant(grant);
    k.router().send(granted).unwrap();
    assert_eq!(
        collect(&mut rx, 1).await,
        ["hit"],
        "only the admitted letter ran"
    );
    assert_eq!(k.stats().live, 1);
}

/// Sets its grant in `start` and rings itself once with an incarnation
/// timer. Told a peer (an `Address`), it calls it at once and again from a
/// detached timer; reports the replies and the ring.
struct Caller {
    grant: Grant,
    events: UnboundedSender<&'static str>,
}

impl Behaviour for Caller {
    fn start<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            ctx.set_grant(self.grant.clone());
            let _ = ctx.timer_after(Duration::from_millis(5), Body::local("ring"));
            Ok(())
        })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            if letter.kind == Kind::Reply {
                let _ = self.events.send("reply");
                return Ok(());
            }
            match letter.payload.take::<Address>() {
                Ok(peer) => {
                    ctx.send(peer.clone(), Kind::Call, Body::local(()))
                        .map_err(|e| ActorFault::failed("h7/internal", e))?;
                    let _ =
                        ctx.send_after(Duration::from_millis(5), peer, Kind::Call, Body::local(()));
                }
                Err(body) => {
                    if body.take::<&'static str>().is_ok_and(|s| s == "ring") {
                        let _ = self.events.send("ring");
                    }
                }
            }
            Ok(())
        })
    }
}

/// Replies to every call.
struct Echo;

impl Behaviour for Echo {
    fn start<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            if letter.kind == Kind::Call {
                ctx.reply(&letter, Body::local(()))
                    .map_err(|e| ActorFault::failed("h7/internal", e))?;
            }
            Ok(())
        })
    }
}

#[tokio::test(start_paused = true)]
async fn what_actors_send_through_ctx_passes_the_warden() {
    let (warden, grant, _home) = warden();
    let gate: Arc<dyn Gate<Body>> = Arc::new(gate(warden));
    let k = Kernel::start(KernelConfig::new(fake_store(), gate)).unwrap();
    let (tx, mut rx) = unbounded_channel();
    let g = grant.clone();
    k.register(
        "h7://you/laptop/thread/*".parse().unwrap(),
        Arc::new(move |_: &Address| {
            Box::new(Caller {
                grant: g.clone(),
                events: tx.clone(),
            }) as Box<dyn Behaviour>
        }),
    );
    k.register(
        "h7://you/laptop/svc/*".parse().unwrap(),
        Arc::new(|_: &Address| Box::new(Echo) as Box<dyn Behaviour>),
    );
    let (caller, echo) = (a("h7://you/laptop/thread/1"), a("h7://you/laptop/svc/echo"));
    let go = Envelope::new(
        Kind::Call,
        a("h7://you/laptop/client/1"),
        caller,
        Body::local(echo),
    )
    .with_grant(grant);
    k.router().send(go).unwrap();
    assert_eq!(
        collect(&mut rx, 3).await,
        ["reply", "reply", "ring"],
        "both calls carried the grant, both replies matched their call, \
         and the incarnation timer reached the actor without a grant"
    );
    assert_eq!(k.stats().restarts, 0, "no send was refused");
}
