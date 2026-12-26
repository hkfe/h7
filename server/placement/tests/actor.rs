#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The placement actor answers adverts and placements through the kernel.

use std::sync::Arc;

use h7_kernel::gate::Gate;
use h7_kernel::store::{ActorStore, BoxFuture, NewEntry, Since, StoreFault};
use h7_kernel::{
    ActorFault, AddrPattern, Address, Behaviour, Body, ChainHead, Ctx, Envelope, Factory, Kernel,
    KernelConfig, Kind, Letter,
};
use h7_placement::{
    NodeAdvert, PlaceRequest, Placement, PlacementFactory, PlacementMsg, PlacementReply,
    placement_address, placement_pattern,
};
use tokio::sync::mpsc;

struct NullStore;

impl ActorStore for NullStore {
    fn append<'a>(
        &'a self,
        addr: &'a Address,
        _e: &'a NewEntry,
    ) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        Box::pin(async move { Ok(ChainHead::genesis(addr)) })
    }
    fn head<'a>(&'a self, addr: &'a Address) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        Box::pin(async move { Ok(ChainHead::genesis(addr)) })
    }
    fn since<'a>(
        &'a self,
        _a: &'a Address,
        _h: ChainHead,
        _m: usize,
    ) -> BoxFuture<'a, Result<Since, StoreFault>> {
        Box::pin(async move {
            Ok(Since::Entries {
                entries: vec![],
                more: false,
            })
        })
    }
    fn flush<'a>(&'a self, _a: &'a Address) -> BoxFuture<'a, Result<(), StoreFault>> {
        Box::pin(async move { Ok(()) })
    }
    fn evict(&self, _a: &Address) -> bool {
        false
    }
}

struct AllowAll;

impl<P> Gate<P> for AllowAll {
    fn admit(
        &self,
        env: Envelope<P>,
        _remote: Option<(u64, [u8; 32])>,
    ) -> Result<Envelope<P>, (&'static str, String)> {
        Ok(env)
    }
}

struct Inbox(mpsc::UnboundedSender<Letter>);

impl Behaviour for Inbox {
    fn start<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }
    fn handle<'a>(
        &'a mut self,
        _ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        let _ = self.0.send(letter);
        Box::pin(async { Ok(()) })
    }
}

fn home() -> Address {
    Address::new("you", "laptop").unwrap()
}

async fn ask(
    kernel: &Kernel,
    rx: &mut mpsc::UnboundedReceiver<Letter>,
    msg: PlacementMsg,
) -> PlacementReply {
    let from: Address = "h7://you/laptop/client/test".parse().unwrap();
    kernel
        .router()
        .send(Envelope::new(
            Kind::Call,
            from,
            placement_address(&home()),
            Body::local(msg),
        ))
        .unwrap();
    let letter = rx.recv().await.unwrap();
    assert_eq!(letter.kind, Kind::Reply);
    letter.payload.take::<PlacementReply>().unwrap()
}

#[tokio::test]
async fn the_actor_places_and_lists() {
    let kernel = Kernel::start(KernelConfig::new(Arc::new(NullStore), Arc::new(AllowAll))).unwrap();
    let factory: Arc<dyn Factory> = Arc::new(PlacementFactory::new(home()).with_clock(|| 1_000));
    kernel.register(placement_pattern(&home()), factory);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let inbox: Arc<dyn Factory> =
        Arc::new(move |_a: &Address| -> Box<dyn Behaviour> { Box::new(Inbox(tx.clone())) });
    kernel.register(
        "h7://you/laptop/client/*".parse::<AddrPattern>().unwrap(),
        inbox,
    );

    let placed = ask(
        &kernel,
        &mut rx,
        PlacementMsg::Place(PlaceRequest {
            node: None,
            backend: "claude".into(),
        }),
    )
    .await;
    assert_eq!(placed, PlacementReply::Placed(Ok(Placement::Home(home()))));

    let ad = NodeAdvert {
        node: Address::new("you", "box").unwrap(),
        backends: vec!["codex".into()],
        hot: 0,
        warm: 0,
        hot_mb: 0,
        budget_mb: 1,
        at_ms: 900,
    };
    assert_eq!(
        ask(&kernel, &mut rx, PlacementMsg::Advertise(ad.clone())).await,
        PlacementReply::Advertised
    );
    assert_eq!(
        ask(&kernel, &mut rx, PlacementMsg::List).await,
        PlacementReply::Adverts(vec![ad])
    );
    let remote = ask(
        &kernel,
        &mut rx,
        PlacementMsg::Place(PlaceRequest {
            node: Some("box".into()),
            backend: "codex".into(),
        }),
    )
    .await;
    assert_eq!(
        remote,
        PlacementReply::Placed(Ok(Placement::Remote(Address::new("you", "box").unwrap())))
    );
}

#[tokio::test]
async fn a_body_it_cannot_read_is_answered_with_a_code() {
    let kernel = Kernel::start(KernelConfig::new(Arc::new(NullStore), Arc::new(AllowAll))).unwrap();
    let factory: Arc<dyn Factory> = Arc::new(PlacementFactory::new(home()));
    kernel.register(placement_pattern(&home()), factory);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let inbox: Arc<dyn Factory> =
        Arc::new(move |_a: &Address| -> Box<dyn Behaviour> { Box::new(Inbox(tx.clone())) });
    kernel.register(
        "h7://you/laptop/client/*".parse::<AddrPattern>().unwrap(),
        inbox,
    );
    let from: Address = "h7://you/laptop/client/test".parse().unwrap();
    kernel
        .router()
        .send(Envelope::new(
            Kind::Call,
            from,
            placement_address(&home()),
            Body::local(7_u8),
        ))
        .unwrap();
    let letter = rx.recv().await.unwrap();
    assert_eq!(letter.kind, Kind::Reply);
    let reply = letter.payload.take::<PlacementReply>().unwrap();
    assert!(
        matches!(
            reply,
            PlacementReply::Failed {
                code: "h7/placement_bad_message",
                ..
            }
        ),
        "{reply:?}"
    );
}
