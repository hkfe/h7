//! H7 0.6.0 placement (spec 7.1, 14, 15): node adverts and the rule
//! "home unless named". Real node links and placement policies are parked;
//! the shapes are not (Plan 9 Decision 13).

mod actor;
mod advert;
mod error;
mod rule;

pub use actor::{
    PlacementFactory, PlacementMsg, PlacementReply, placement_address, placement_pattern,
};
pub use advert::{Adverts, NodeAdvert};
pub use error::{PlacementError, codes};
pub use rule::{PlaceRequest, Placement, place};
