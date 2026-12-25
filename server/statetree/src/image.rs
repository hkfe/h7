//! Log positions, property sources and the checkpoint image.

use h7_kernel::{Address, Hash, genesis_hash};

use crate::value::Value;

/// "I have up to #seq with hash h" for one thread's log (spec 6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Mark {
    pub seq: u64,
    pub hash: Hash,
}

impl Mark {
    /// Before entry #1: seq 0 with the thread's genesis hash (Plan 1A).
    pub fn genesis(thread: &Address) -> Mark {
        Mark {
            seq: 0,
            hash: genesis_hash(thread),
        }
    }
}

/// The log entry that last set a property.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Src {
    pub thread: Address,
    pub seq: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PropImage {
    pub name: String,
    pub value: Value,
    pub src: Option<Src>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NodeImage {
    pub addr: Address,
    /// The node type's name (not its kind), so a renamed path kind is caught.
    pub ty: String,
    pub props: Vec<PropImage>,
}

/// Everything a checkpoint holds: derived nodes (never ephemeral ones),
/// every thread's position, the tombstone floors, and the deriver rules
/// they were derived with.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Image {
    pub rules: u32,
    pub positions: Vec<(Address, Mark)>,
    pub floors: Vec<(Address, u64)>,
    pub nodes: Vec<NodeImage>,
}
