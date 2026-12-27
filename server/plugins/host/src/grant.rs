//! The plugin's own grant (decision 4): minted at every start and again
//! every half lifetime while the plugin runs.

use std::collections::BTreeSet;
use std::time::Duration;

use h7_identity::{GrantError, GrantToken, Keypair, Level, Limits, Tools, mint};

use crate::catalog::Uses;

pub const GRANT_LIFETIME: Duration = Duration::from_secs(24 * 3600);
pub const GRANT_RENEW: Duration = Duration::from_secs(12 * 3600);

/// Every plugin calls its dependencies' exports and wakes lazy libraries
/// through these (decision 9, 12); `Plugins:Get` checks the dependency list.
pub const PLUGIN_TOOLS: [&str; 2] = ["plugin:invoke", "plugin:exports"];

/// The limits of a plugin grant: I1, the declared tools plus
/// [`PLUGIN_TOOLS`], `plugin_agents` children, no workspace, no budgets.
pub fn limits(
    owner: &str,
    uses: &Uses,
    plugin_agents: u32,
    now_secs: u64,
    lifetime: Duration,
) -> Limits {
    let mut tools: BTreeSet<&str> = uses.tools.iter().map(String::as_str).collect();
    tools.extend(PLUGIN_TOOLS);
    Limits {
        owner: owner.to_string(),
        tools: Tools::only(tools),
        workspace: None,
        token_budget: None,
        wall_budget_ms: None,
        concurrency: Some(plugin_agents),
        isolation: Level::I1,
        expires_at: now_secs.saturating_add(lifetime.as_secs()),
    }
}

/// The grant [`limits`] describes, signed by `key` (the node key).
pub fn mint_for(
    key: &Keypair,
    owner: &str,
    uses: &Uses,
    plugin_agents: u32,
    now_secs: u64,
    lifetime: Duration,
) -> Result<GrantToken, GrantError> {
    mint(key, &limits(owner, uses, plugin_agents, now_secs, lifetime))
}

/// When to mint again: half the lifetime.
pub fn renew_after(lifetime: Duration) -> Duration {
    lifetime / 2
}
