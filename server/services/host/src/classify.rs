//! The node's `Classify<Body>` for the router's `WardenGate` (Plan 7
//! decision 4): a call becomes the schema tool it needs, with its paths.

use std::collections::HashMap;
use std::sync::Arc;

use h7_kernel::{Address, Body, Envelope};
use h7_services_api::{pb, registry, rt};
use h7_warden::{Action, Classify, Paths};
use prost::Message;

use crate::hosted::Hosted;

/// The tool name of anything the gate cannot read.
pub const UNKNOWN_TOOL: &str = "h7:unknown";

pub struct HostClassify {
    services: HashMap<String, Arc<dyn Hosted>>,
    kinds: HashMap<String, String>,
}

impl Default for HostClassify {
    fn default() -> Self {
        HostClassify::new()
    }
}

impl HostClassify {
    pub fn new() -> HostClassify {
        let kinds = [
            ("thread", "thread"),
            ("agent", "thread"),
            ("workflow", "thread"),
            ("gateway", "gateway"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        HostClassify {
            services: HashMap::new(),
            kinds,
        }
    }

    pub fn with(mut self, svc: Arc<dyn Hosted>) -> HostClassify {
        self.services.insert(svc.key().to_owned(), svc);
        self
    }

    pub fn route_kind(mut self, kind: &str, key: &str) -> HostClassify {
        self.kinds.insert(kind.to_owned(), key.to_owned());
        self
    }

    /// The id of the address's `svc` pair, else the service its last kind maps to.
    pub fn service_key(&self, to: &Address) -> Option<String> {
        if let Some((_, id)) = to.pairs().find(|(kind, _)| *kind == "svc") {
            return Some(id.to_owned());
        }
        to.kind().and_then(|kind| self.kinds.get(kind).cloned())
    }
}

fn unknown() -> Action {
    Action::Tool {
        name: UNKNOWN_TOOL.to_owned(),
        paths: Paths::Unknown,
        web: false,
    }
}

fn peek_call(body: &Body) -> Option<pb::common::Call> {
    if let Some(call) = body.get::<pb::common::Call>() {
        return Some(call.clone());
    }
    body.as_wire()
        .and_then(|bytes| pb::common::Call::decode(bytes.as_ref()).ok())
}

impl Classify<Body> for HostClassify {
    fn action(&self, env: &Envelope<Body>) -> Action {
        let (Some(call), Some(key)) = (peek_call(&env.payload), self.service_key(&env.to)) else {
            return unknown();
        };
        match call.target {
            Some(pb::common::call::Target::Method(method)) => match registry::method(&key, &method)
            {
                Some(info) if info.requires.spawns => Action::Spawn,
                Some(info) => {
                    let svc = self.services.get(&key);
                    let paths = match (svc, info.requires.workspace) {
                        (Some(svc), rt::Workspace::Read | rt::Workspace::Write) => {
                            svc.paths(&method, &call.args)
                        }
                        _ => Paths::None,
                    };
                    let web = svc.is_some_and(|svc| svc.web(&method));
                    Action::Tool {
                        name: info.requires.tool.to_owned(),
                        paths,
                        web,
                    }
                }
                None => Action::Tool {
                    name: format!("{key}:{method}"),
                    paths: Paths::None,
                    web: false,
                },
            },
            Some(pb::common::call::Target::Remote(remote)) => match registry::remote(&key, &remote)
            {
                Some(info) => Action::Tool {
                    name: info.requires.tool.to_owned(),
                    paths: Paths::None,
                    web: false,
                },
                None => unknown(),
            },
            None => unknown(),
        }
    }
}
