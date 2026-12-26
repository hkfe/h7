use std::time::{SystemTime, UNIX_EPOCH};

use h7_kernel::store::BoxFuture;
use h7_kernel::{ActorFault, AddrPattern, Address, Behaviour, Body, Ctx, Factory, Kind, Letter};

use crate::advert::{Adverts, NodeAdvert};
use crate::error::{PlacementError, codes};
use crate::rule::{PlaceRequest, Placement, place};

#[derive(Clone, Debug, PartialEq)]
pub enum PlacementMsg {
    Advertise(NodeAdvert),
    Place(PlaceRequest),
    List,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PlacementReply {
    Advertised,
    Placed(Result<Placement, PlacementError>),
    Adverts(Vec<NodeAdvert>),
    Failed { code: &'static str, message: String },
}

/// `h7://<owner>/<node>/placement/main`.
pub fn placement_address(home: &Address) -> Address {
    // "placement" and "main" are valid segments, so this cannot fail; fall
    // back to the node address rather than panic, but shout in debug builds
    // if segment validation ever changes.
    match home.node_address().child("placement", "main") {
        Ok(addr) => addr,
        Err(_) => {
            debug_assert!(false, "placement/main must be a valid child address");
            home.node_address()
        }
    }
}

pub fn placement_pattern(home: &Address) -> AddrPattern {
    AddrPattern::exact(&placement_address(home))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub struct PlacementFactory {
    home: Address,
    stale_ms: u64,
    clock: fn() -> u64,
}

impl PlacementFactory {
    pub fn new(home: Address) -> PlacementFactory {
        PlacementFactory {
            home,
            stale_ms: Adverts::DEFAULT_STALE_MS,
            clock: now_ms,
        }
    }

    pub fn with_stale_ms(mut self, ms: u64) -> PlacementFactory {
        self.stale_ms = ms;
        self
    }

    pub fn with_clock(mut self, clock: fn() -> u64) -> PlacementFactory {
        self.clock = clock;
        self
    }
}

impl Factory for PlacementFactory {
    fn make(&self, _addr: &Address) -> Box<dyn Behaviour> {
        Box::new(PlacementActor {
            adverts: Adverts::new(self.home.clone(), self.stale_ms),
            clock: self.clock,
        })
    }
}

struct PlacementActor {
    adverts: Adverts,
    clock: fn() -> u64,
}

impl Behaviour for PlacementActor {
    fn start<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        mut letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            let body = std::mem::replace(&mut letter.payload, Body::local(()));
            let reply = match body.take::<PlacementMsg>() {
                Ok(PlacementMsg::Advertise(ad)) => match self.adverts.advertise(ad) {
                    Ok(()) => PlacementReply::Advertised,
                    Err(e) => PlacementReply::Failed {
                        code: e.code(),
                        message: e.to_string(),
                    },
                },
                Ok(PlacementMsg::Place(req)) => {
                    PlacementReply::Placed(place(&self.adverts, &req, (self.clock)()))
                }
                Ok(PlacementMsg::List) => PlacementReply::Adverts(self.adverts.list()),
                Err(_) => PlacementReply::Failed {
                    code: codes::BAD_MESSAGE,
                    message: "the placement actor reads only placement messages".to_owned(),
                },
            };
            if letter.kind == Kind::Call
                && let Err(e) = ctx.reply(&letter, Body::local(reply))
            {
                // The caller is gone or busy; its own wait times out. The
                // kernel counts undelivered letters; this names the call.
                tracing::warn!(error = %e, "placement reply not delivered");
            }
            Ok(())
        })
    }
}
