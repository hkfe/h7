//! Remotes (spec 9.3) come from Plan 5's generated registry: this module
//! only reads `RemoteInfo` and routes a remote to the service that answers
//! it through that service's generated `dispatch_remote`.

use std::collections::HashMap;
use std::sync::Arc;

use h7_identity::VerifiedGrant;
use h7_kernel::{Address, MsgId};
use h7_services_api::registry;
use h7_services_api::rt::{self, Direction, Per, RemoteInfo, RemoteKind};

use crate::codec::pb::gateway as g;
use crate::rate::Rate;

/// `"<service>.<remote>"`, the name clients use.
pub fn remote_id(info: &RemoteInfo) -> String {
    format!("{}.{}", info.service, info.remote)
}

/// The remote's schema rate as a session limiter rate.
pub fn rate_of(info: &RemoteInfo) -> Rate {
    let per_secs = match info.rate.per {
        Per::Second => 1,
        Per::Minute => 60,
    };
    Rate {
        count: info.rate.count,
        per_secs,
    }
}

/// A client sends it: a function, or an event or unreliable remote going
/// client-to-server or both ways.
pub fn from_client(info: &RemoteInfo) -> bool {
    info.kind == RemoteKind::Function
        || matches!(info.direction, Direction::ClientToServer | Direction::Both)
}

/// The server sends it: an event or unreliable remote going
/// server-to-client or both ways.
pub fn to_client(info: &RemoteInfo) -> bool {
    info.kind != RemoteKind::Function
        && matches!(info.direction, Direction::ServerToClient | Direction::Both)
}

/// Every remote's rate, for `AttachInfo.limits` (spec 10.1). Every remote
/// is client-facing by definition.
pub fn limits() -> Vec<g::RemoteLimit> {
    registry::REMOTES
        .iter()
        .map(|r| {
            let rate = rate_of(r);
            g::RemoteLimit {
                remote: remote_id(r),
                count: rate.count,
                per_secs: rate.per_secs,
            }
        })
        .collect()
}

/// What a remote's service is told about the caller.
pub struct RemoteCtx {
    pub client: Address,
    pub grant: Arc<VerifiedGrant>,
    /// The client's call this remote answers: the cause of what it leads
    /// to (contract spec 8.5). None for a remote event.
    pub cause: Option<MsgId>,
}

/// A service answers its remotes by calling its generated
/// `h7_services_api::<key>::dispatch_remote(self, ctx, remote, args)`.
pub trait RemoteService: Send + Sync + 'static {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a RemoteCtx,
        remote: &str,
        args: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError>;
}

/// The services that answer remotes, by service key.
#[derive(Clone, Default)]
pub struct RemoteServices {
    map: HashMap<&'static str, Arc<dyn RemoteService>>,
}

impl RemoteServices {
    pub fn new() -> RemoteServices {
        RemoteServices::default()
    }

    pub fn add(&mut self, service: &'static str, s: Arc<dyn RemoteService>) {
        self.map.insert(service, s);
    }

    pub fn get(&self, service: &str) -> Option<Arc<dyn RemoteService>> {
        self.map.get(service).cloned()
    }
}
