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
    /// Types picked by the parent's kind too, with that parent kind: a
    /// node type whose lifetime depends on where it lives. A short list.
    under: Vec<(&'static str, &'static NodeType)>,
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

    /// Makes `ty` the type of a `ty.kind` node whose parent's kind is
    /// `parent`. It is the same node type as the one of its kind, by name
    /// and props, with its own lifetime: a `Prompt` under a plugin is live
    /// state, under a thread it comes from the log (contract spec 5.4).
    pub fn with_under(
        mut self,
        parent: &'static str,
        ty: &'static NodeType,
    ) -> Result<NodeTypes, TreeError> {
        match self.by_kind.get(ty.kind) {
            Some(base) if base.name == ty.name && base.props == ty.props => {}
            _ => return Err(TreeError::UnknownType(format!("{parent}/*/{}", ty.kind))),
        }
        if self
            .under
            .iter()
            .any(|(p, t)| *p == parent && t.kind == ty.kind)
        {
            return Err(TreeError::DuplicateKind(format!("{parent}/*/{}", ty.kind)));
        }
        self.under.push((parent, ty));
        Ok(self)
    }

    pub fn for_kind(&self, kind: &str) -> Option<&'static NodeType> {
        self.by_kind.get(kind).copied()
    }

    pub fn for_name(&self, name: &str) -> Option<&'static NodeType> {
        self.by_name.get(name).copied()
    }

    /// The type of the node at `addr`: by its last kind, or by its
    /// parent's kind and its own when [`NodeTypes::with_under`] set one.
    pub fn for_addr(&self, addr: &Address) -> Option<&'static NodeType> {
        let kind = addr.kind()?;
        if !self.under.is_empty() {
            let depth = addr.depth();
            let parent = depth
                .checked_sub(2)
                .and_then(|i| addr.pairs().nth(i))
                .map(|(k, _)| k);
            if let Some(parent) = parent
                && let Some((_, ty)) = self
                    .under
                    .iter()
                    .find(|(p, t)| *p == parent && t.kind == kind)
            {
                return Some(*ty);
            }
        }
        self.for_kind(kind)
    }

    pub fn iter(&self) -> impl Iterator<Item = &'static NodeType> + '_ {
        self.by_kind.values().copied()
    }
}
