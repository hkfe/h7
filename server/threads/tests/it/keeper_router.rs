#![allow(clippy::unwrap_used, clippy::expect_used)]

//! `KernelActions` against the real kernel router: a busy advert is
//! dropped (the next one replaces it), a busy `Cool` is sent again.

use std::sync::Arc;
use std::time::{Duration, Instant};

use h7_kernel::gate::Gate;
use h7_kernel::store::{ActorStore, BoxFuture, NewEntry, Since, StoreFault};
use h7_kernel::{
    ActorFault, AddrPattern, Address, Behaviour, ChainHead, Ctx, Envelope, Factory, Grant, Kernel,
    KernelConfig, Letter,
};
use h7_placement::{NodeAdvert, PlacementMsg, placement_pattern};
use h7_services_api::pb;
use h7_store::StoreConfig;
use h7_store::store::Store;
use h7_threads::keeper::{KeeperActions, KernelActions, OpenNotice};
use h7_threads::kinds::tree;
use h7_threads::msg::ThreadMsg;
use prost::Message;
use tokio::sync::{Semaphore, mpsc};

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

/// Reports each letter, then holds it until the gate opens, so its
/// mailbox (bound 1) stays full.
struct Held {
    seen: mpsc::UnboundedSender<Letter>,
    gate: Arc<Semaphore>,
}

impl Behaviour for Held {
    fn start<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }
    fn handle<'a>(
        &'a mut self,
        _ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        let _ = self.seen.send(letter);
        let gate = self.gate.clone();
        Box::pin(async move {
            let _permit = gate.acquire().await;
            Ok(())
        })
    }
}

fn home() -> Address {
    Address::new("you", "laptop").unwrap()
}

fn advert(at_ms: u64) -> NodeAdvert {
    NodeAdvert {
        node: home(),
        backends: vec!["claude".into()],
        hot: 0,
        warm: 0,
        hot_mb: 0,
        budget_mb: 1,
        at_ms,
    }
}

#[tokio::test]
async fn a_busy_advert_is_dropped_and_a_busy_cool_is_sent_again() {
    let cfg = KernelConfig::new(Arc::new(NullStore), Arc::new(AllowAll)).with_mailbox(1);
    let kernel = Arc::new(Kernel::start(cfg).unwrap());
    let gate = Arc::new(Semaphore::new(0));
    let (tx, mut rx) = mpsc::unbounded_channel::<Letter>();
    let opener = gate.clone();
    let held = move |_a: &Address| -> Box<dyn Behaviour> {
        Box::new(Held {
            seen: tx.clone(),
            gate: gate.clone(),
        })
    };
    let placement: Arc<dyn Factory> = Arc::new(held.clone());
    kernel.register(placement_pattern(&home()), placement);
    let threads: Arc<dyn Factory> = Arc::new(held);
    kernel.register(
        "h7://you/laptop/thread/*".parse::<AddrPattern>().unwrap(),
        threads,
    );

    let actions = KernelActions::new(
        kernel.clone(),
        Arc::new(NullStore),
        home(),
        Arc::new(Grant::None),
    );
    let thread: Address = "h7://you/laptop/thread/t1".parse().unwrap();
    // The first of each is held in its actor; the rest find a full mailbox.
    for at in 0..5 {
        actions.advertise(advert(at));
    }
    for _ in 0..3 {
        actions.cool(&thread);
    }

    let mut adverts = Vec::new();
    let mut cools = 0;
    let mut opened = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(100), rx.recv()).await {
            Ok(Some(letter)) => {
                if let Some(PlacementMsg::Advertise(ad)) = letter.payload.get::<PlacementMsg>() {
                    adverts.push(ad.at_ms);
                } else if let Some(ThreadMsg::Cool) = letter.payload.get::<ThreadMsg>() {
                    cools += 1;
                }
            }
            Ok(None) => break,
            Err(_) if !opened => {
                // Both actors hold their first letter: open the gate.
                opened = true;
                opener.add_permits(1_000);
            }
            Err(_) if cools == 3 => break,
            Err(_) => {}
        }
    }
    assert_eq!(cools, 3, "every busy Cool is sent again");
    assert_eq!(adverts, vec![0], "busy adverts are dropped, not resent");
}

#[tokio::test]
async fn the_open_notices_are_read_from_the_whole_log() {
    let cfg = KernelConfig::new(Arc::new(NullStore), Arc::new(AllowAll));
    let kernel = Arc::new(Kernel::start(cfg).unwrap());
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(StoreConfig::new(dir.path())).unwrap();
    let logs = Arc::new(store.logs().clone());
    let act = KernelActions::new(kernel, logs, home(), Arc::new(Grant::None));
    let raise = |id: String, who: &str| {
        let ev = pb::tree::NoticeEvent {
            id,
            message: format!("h7://you/laptop/{who}: it broke: badly"),
            ..Default::default()
        };
        act.record(tree::NOTICE, ev.encode_to_vec())
    };
    // More than one page.
    for i in 0..700 {
        raise(format!("n{i}"), "plugin/a").await.unwrap();
        if i != 3 {
            let ev = pb::tree::NoticeClearedEvent {
                id: format!("n{i}"),
            };
            act.record(tree::NOTICE_CLEARED, ev.encode_to_vec())
                .await
                .unwrap();
        }
    }
    raise("last".into(), "plugin/b").await.unwrap();
    let open = |id: &str, about: &str| OpenNotice {
        id: id.into(),
        about: about.into(),
    };
    assert_eq!(
        act.open_notices().await.unwrap(),
        [
            open("n3", "h7://you/laptop/plugin/a"),
            open("last", "h7://you/laptop/plugin/b")
        ]
    );
}
