//! Summary subscriptions (spec 9.3): counts, states, tokens and phase
//! progress for a pattern, instead of every node of a large swarm.

use std::collections::BTreeMap;

use h7_kernel::AddrPattern;

use crate::tree::{StateTree, View};

/// What a summary subscription sends. Maps are ordered, so two summaries of
/// the same tree are equal and `!=` tells whether anything changed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// Number of nodes under the pattern.
    pub nodes: u64,
    /// Node type name to count.
    pub by_type: BTreeMap<String, u64>,
    /// `status` value to count, for the nodes that have one.
    pub by_status: BTreeMap<String, u64>,
    /// Sum of `tokens`.
    pub tokens: u64,
    /// Sum of `phases_done`.
    pub phases_done: u64,
    /// Sum of `phases_total`.
    pub phases_total: u64,
}

/// Summarise the nodes that match `pattern`. Only the client view is
/// counted: server-only nodes and properties are never seen.
pub fn summarize(tree: &StateTree, pattern: &AddrPattern) -> Summary {
    let mut s = Summary::default();
    tree.visit(pattern, View::Client, &mut |n| {
        s.nodes += 1;
        *s.by_type.entry(n.ty.name.to_owned()).or_default() += 1;
        if let Some(status) = n.get("status").and_then(|v| v.as_str()) {
            *s.by_status.entry(status.to_owned()).or_default() += 1;
        }
        let num = |p: &str| n.get(p).and_then(|v| v.as_u64()).unwrap_or(0);
        s.tokens = s.tokens.saturating_add(num("tokens"));
        s.phases_done = s.phases_done.saturating_add(num("phases_done"));
        s.phases_total = s.phases_total.saturating_add(num("phases_total"));
    });
    s
}
