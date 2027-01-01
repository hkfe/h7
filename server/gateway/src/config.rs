//! Gateway settings. Defaults follow spec 10.1 (`mailbox = 1024`).

use std::time::Duration;

use h7_kernel::Address;
use h7_services_api::registry;

use crate::GatewayError;

#[derive(Clone, Debug)]
pub struct GatewayConfig {
    /// `h7://<owner>/<node>/gateway/main`.
    pub address: Address,
    /// Session mailbox (spec 10.1 `mailbox`).
    pub mailbox: usize,
    /// Envelopes waiting for a slow link before the session stops reading
    /// its mailbox.
    pub control_queue: usize,
    /// Nodes or changes per tree batch.
    pub page: usize,
    /// Log entries per batch.
    pub log_page: usize,
    /// Subscriptions per session.
    pub max_subs: usize,
    /// Shortest summary interval a client may ask for.
    pub summary_min: Duration,
    /// Summary interval when the client asks for none ("a few times a second").
    pub summary_default: Duration,
    /// `retry_after` when a session mailbox is full.
    pub busy_retry: Duration,
    /// Shortest pause after a busy link.
    pub link_retry_min: Duration,
    /// Prompt decisions remembered until the owner closes them.
    pub decided_cap: usize,
    /// Rate-limited client events held per session before it stops reading.
    pub held_cap: usize,
    /// Lifetime of a grant minted for a client.
    pub client_grant_ttl: Duration,
    /// The service capabilities this node gives (`AttachInfo.features`),
    /// fixed for the server's life. Every service of the schema unless the
    /// server leaves some out.
    pub features: Vec<String>,
    /// The short commit the server was built from (`AttachInfo`). None
    /// shows as unknown.
    pub server_commit: Option<String>,
    /// dev, nightly or stable (`AttachInfo`). None shows as unknown.
    pub server_channel: Option<String>,
}

impl GatewayConfig {
    /// Defaults for the gateway on `node`. Any address below a node works:
    /// the gateway lives at `<node>/gateway/main`.
    pub fn new(node: &Address) -> Result<GatewayConfig, GatewayError> {
        let address = node
            .node_address()
            .child("gateway", "main")
            .map_err(|e| GatewayError::BadRequest(e.to_string()))?;
        Ok(GatewayConfig {
            address,
            mailbox: 1024,
            control_queue: 256,
            page: 256,
            log_page: 256,
            max_subs: 64,
            summary_min: Duration::from_millis(100),
            summary_default: Duration::from_millis(250),
            busy_retry: Duration::from_millis(10),
            link_retry_min: Duration::from_millis(5),
            decided_cap: 4096,
            held_cap: 256,
            client_grant_ttl: Duration::from_secs(24 * 3600),
            features: registry::CAPABILITIES
                .iter()
                .map(|c| (*c).to_owned())
                .collect(),
            server_commit: None,
            server_channel: None,
        })
    }
}
