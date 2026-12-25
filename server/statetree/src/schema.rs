//! Node types. Generated from `server/services/schema/tree.toml` by the
//! build script (Task 15); tests write them by hand.

use std::collections::BTreeMap;

use h7_kernel::Address;

use crate::TreeError;
use crate::value::ValueKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Visibility {
    Replicated,
    ServerOnly,
}

/// Derived nodes come from logs and are checkpointed; ephemeral ones
/// (presence) are live session state, written only by the gateway.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lifetime {
    Derived,
    Ephemeral,
}

#[derive(Debug, PartialEq)]
pub struct PropDef {
    pub name: &'static str,
    /// The schema field number (the property's number in `<Node>Node`).
    pub n: u32,
    pub kind: ValueKind,
    pub visibility: Visibility,
    /// Marked `coalesce` in the schema: changes often (tokens, typing).
    pub coalesce: bool,
}

#[derive(Debug, PartialEq)]
pub struct NodeType {
    pub name: &'static str,
    /// The address kind that selects this type: the last `kind/id` pair.
    pub kind: &'static str,
    pub visibility: Visibility,
    pub lifetime: Lifetime,
    pub props: &'static [PropDef],
}

impl NodeType {
    pub fn prop(&self, name: &str) -> Option<&'static PropDef> {
        let props: &'static [PropDef] = self.props;
        props.iter().find(|p| p.name == name)
    }

    /// Whether a client may see this property: the node and the property
    /// are both replicated.
    pub fn shows(&self, prop: &PropDef) -> bool {
        self.visibility == Visibility::Replicated && prop.visibility == Visibility::Replicated
    }
}

#[derive(Clone, Debug, Default)]
pub struct NodeTypes {
    by_kind: BTreeMap<&'static str, &'static NodeType>,
    by_name: BTreeMap<&'static str, &'static NodeType>,
}

impl NodeTypes {
    pub fn new(types: &[&'static NodeType]) -> Result<NodeTypes, TreeError> {
        let mut out = NodeTypes::default();
        for t in types {
            if out.by_kind.insert(t.kind, t).is_some() {
                return Err(TreeError::DuplicateKind(t.kind.to_owned()));
            }
            out.by_name.insert(t.name, t);
        }
        Ok(out)
    }

    pub fn for_kind(&self, kind: &str) -> Option<&'static NodeType> {
        self.by_kind.get(kind).copied()
    }

    pub fn for_name(&self, name: &str) -> Option<&'static NodeType> {
        self.by_name.get(name).copied()
    }

    pub fn for_addr(&self, addr: &Address) -> Option<&'static NodeType> {
        addr.kind().and_then(|k| self.for_kind(k))
    }

    pub fn iter(&self) -> impl Iterator<Item = &'static NodeType> + '_ {
        self.by_kind.values().copied()
    }
}
