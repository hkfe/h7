//! H7's side of JSON-RPC: request ids, the requests awaiting an answer, and
//! the ones a backend is slow to answer.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use h7_backend_contract::rpc::{RpcId, RpcResponse};
use serde_json::{Value, json};

/// A request H7 sent.
#[derive(Clone, Debug, PartialEq)]
pub struct Sent {
    pub id: RpcId,
    pub method: String,
    /// What the driver wants to remember with it (a mode being set).
    pub tag: Option<String>,
    pub at: Instant,
}

#[derive(Debug)]
pub struct RpcOutbox {
    version: bool,
    next: i64,
    pending: BTreeMap<i64, Sent>,
    told: BTreeSet<i64>,
}

impl RpcOutbox {
    pub fn new(version: bool) -> RpcOutbox {
        RpcOutbox {
            version,
            next: 1,
            pending: BTreeMap::new(),
            told: BTreeSet::new(),
        }
    }

    pub fn request(&mut self, method: &str, params: Value) -> (RpcId, String) {
        self.make(method, params, None, true)
    }

    pub fn request_tagged(&mut self, method: &str, params: Value, tag: &str) -> (RpcId, String) {
        self.make(method, params, Some(tag), true)
    }

    pub fn request_untracked(&mut self, method: &str, params: Value) -> (RpcId, String) {
        self.make(method, params, None, false)
    }

    pub fn notify(&self, method: &str, params: Value) -> String {
        let mut line = json!({"method": method, "params": params});
        if self.version {
            line["jsonrpc"] = json!("2.0");
        }
        line.to_string()
    }

    pub fn resolve(&mut self, response: &RpcResponse) -> Option<Sent> {
        match &response.id {
            RpcId::Num(n) => {
                self.told.remove(n);
                self.pending.remove(n)
            }
            RpcId::Str(_) => None,
        }
    }

    pub fn overdue(&mut self, now: Instant, limit: Duration) -> Vec<Sent> {
        let late: Vec<i64> = self
            .pending
            .iter()
            .filter(|(n, sent)| {
                now.saturating_duration_since(sent.at) >= limit && !self.told.contains(n)
            })
            .map(|(n, _)| *n)
            .collect();
        late.into_iter()
            .filter_map(|n| {
                self.told.insert(n);
                self.pending.get(&n).cloned()
            })
            .collect()
    }

    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    pub fn drain(&mut self) -> Vec<Sent> {
        self.told.clear();
        std::mem::take(&mut self.pending).into_values().collect()
    }

    fn make(
        &mut self,
        method: &str,
        params: Value,
        tag: Option<&str>,
        track: bool,
    ) -> (RpcId, String) {
        let n = self.next;
        self.next += 1;
        let id = RpcId::Num(n);
        if track {
            let sent = Sent {
                id: id.clone(),
                method: method.to_owned(),
                tag: tag.map(str::to_owned),
                at: Instant::now(),
            };
            self.pending.insert(n, sent);
        }
        let mut line = json!({"id": n, "method": method, "params": params});
        if self.version {
            line["jsonrpc"] = json!("2.0");
        }
        (id, line.to_string())
    }
}
