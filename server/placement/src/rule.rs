use h7_kernel::Address;

use crate::advert::Adverts;
use crate::error::PlacementError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaceRequest {
    /// A node petname the caller named, if any.
    pub node: Option<String>,
    pub backend: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Placement {
    Home(Address),
    Remote(Address),
}

impl Placement {
    pub fn node(&self) -> &Address {
        match self {
            Placement::Home(a) | Placement::Remote(a) => a,
        }
    }

    /// The home node, or `Remote` refused: 0.6.0 has no node links.
    pub fn local(self) -> Result<Address, PlacementError> {
        match self {
            Placement::Home(a) => Ok(a),
            Placement::Remote(a) => Err(PlacementError::Remote {
                node: a.node().to_owned(),
            }),
        }
    }
}

/// The 0.6.0 rule: home unless another node is named (spec 7.1). An advert
/// exactly `stale_after_ms` old still counts as fresh.
pub fn place(
    adverts: &Adverts,
    req: &PlaceRequest,
    now_ms: u64,
) -> Result<Placement, PlacementError> {
    let home = adverts.home();
    let named = match req.node.as_deref() {
        None => return Ok(Placement::Home(home.clone())),
        Some(n) if n == home.node() => return Ok(Placement::Home(home.clone())),
        Some(n) => n,
    };
    let ad = adverts
        .get(named)
        .ok_or_else(|| PlacementError::UnknownNode {
            node: named.to_owned(),
        })?;
    let age_ms = now_ms.saturating_sub(ad.at_ms);
    if age_ms > adverts.stale_after_ms() {
        return Err(PlacementError::Stale {
            node: named.to_owned(),
            age_ms,
        });
    }
    if !ad.backends.iter().any(|b| b == &req.backend) {
        return Err(PlacementError::NoBackend {
            node: named.to_owned(),
            backend: req.backend.clone(),
        });
    }
    Ok(Placement::Remote(ad.node.clone()))
}
