use std::collections::BTreeMap;

use h7_kernel::Address;

use crate::error::PlacementError;

/// What a node says about itself (ephemeral; never logged).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeAdvert {
    /// The node's address, `h7://<owner>/<node>`.
    pub node: Address,
    pub backends: Vec<String>,
    pub hot: u32,
    pub warm: u32,
    pub hot_mb: u64,
    pub budget_mb: u64,
    pub at_ms: u64,
}

/// The adverts this node has heard, newest per node, in memory only.
pub struct Adverts {
    home: Address,
    stale_after_ms: u64,
    nodes: BTreeMap<String, NodeAdvert>,
}

impl Adverts {
    pub const DEFAULT_STALE_MS: u64 = 60_000;
    /// The most nodes kept. Past it a new node's advert pushes out the
    /// oldest advert, so a peer that names many nodes cannot grow the map
    /// without bound.
    pub const MAX_NODES: usize = 1_024;

    pub fn new(home: Address, stale_after_ms: u64) -> Adverts {
        Adverts {
            home: home.node_address(),
            stale_after_ms,
            nodes: BTreeMap::new(),
        }
    }

    pub fn home(&self) -> &Address {
        &self.home
    }

    pub fn stale_after_ms(&self) -> u64 {
        self.stale_after_ms
    }

    /// Keeps the newest advert per node; adverts of another owner are refused.
    /// When [`Adverts::MAX_NODES`] nodes are known, a new node replaces the
    /// node with the oldest advert, or is dropped if its own advert is older.
    pub fn advertise(&mut self, advert: NodeAdvert) -> Result<(), PlacementError> {
        if advert.node.owner() != self.home.owner() {
            return Err(PlacementError::Owner {
                want: self.home.owner().to_owned(),
                got: advert.node.owner().to_owned(),
            });
        }
        let name = advert.node.node().to_owned();
        match self.nodes.get(&name) {
            Some(old) if old.at_ms > advert.at_ms => {}
            Some(_) => {
                self.nodes.insert(name, advert);
            }
            None => {
                if self.nodes.len() >= Self::MAX_NODES {
                    let oldest = self
                        .nodes
                        .iter()
                        .min_by_key(|(_, ad)| ad.at_ms)
                        .map(|(n, ad)| (n.clone(), ad.at_ms));
                    match oldest {
                        Some((old_name, old_at)) if old_at <= advert.at_ms => {
                            self.nodes.remove(&old_name);
                        }
                        _ => return Ok(()),
                    }
                }
                self.nodes.insert(name, advert);
            }
        }
        Ok(())
    }

    pub fn get(&self, node: &str) -> Option<&NodeAdvert> {
        self.nodes.get(node)
    }

    pub fn list(&self) -> Vec<NodeAdvert> {
        self.nodes.values().cloned().collect()
    }
}
