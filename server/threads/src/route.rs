//! A thread's route: the backend, model and account that run its turns
//! (routes spec 5, 6). The applied route comes from the log alone
//! (`thread.created`, `backend_swapped`, `model_changed`, `route_changed`),
//! so an old entry's origin is the route applied at its seq (spec 10).

use h7_services_api::pb::thread as t;
use serde::{Deserialize, Serialize};

/// What runs a thread's turns. Unset model: the backend's default. Unset
/// account: the backend's default login.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    pub backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

impl Route {
    pub fn new(backend: impl Into<String>, model: Option<String>) -> Route {
        Route {
            backend: backend.into(),
            model,
            account: None,
        }
    }

    /// The route an entry names. An empty model or account is unset.
    pub fn of(r: &t::Route) -> Route {
        let set = |v: &Option<String>| v.clone().filter(|s| !s.is_empty());
        Route {
            backend: r.backend.clone(),
            model: set(&r.model),
            account: set(&r.account),
        }
    }

    pub fn to_pb(&self) -> t::Route {
        t::Route {
            backend: self.backend.clone(),
            model: self.model.clone(),
            account: self.account.clone(),
        }
    }

    /// Its native session's key in `ThreadState::native`.
    pub fn key(&self) -> String {
        native_key(&self.backend, self.account.as_deref())
    }

    /// Whether `other` runs in the same native session: the same backend
    /// and account.
    pub fn same_session(&self, other: &Route) -> bool {
        self.key() == other.key()
    }

    /// What a move from this route to `to` does to the native session.
    pub fn change_to(&self, to: &Route) -> t::RouteChange {
        if self.same_session(to) {
            t::RouteChange::Model
        } else {
            t::RouteChange::Session
        }
    }
}

/// The key of a native session: `<backend>` for the default login,
/// `<backend>:<account>` otherwise. Backend ids never hold ':'.
pub fn native_key(backend: &str, account: Option<&str>) -> String {
    match account.filter(|a| !a.is_empty()) {
        Some(account) => format!("{backend}:{account}"),
        None => backend.to_owned(),
    }
}

/// A backend's own session of this thread (routes spec 7.1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Native {
    pub session_id: String,
    /// The last log seq this session has seen.
    pub synced_to: u64,
    /// The model it said it runs, if it said.
    #[serde(default)]
    pub model: Option<String>,
}

/// The next message seeds this route (routes spec 7.1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeedDue {
    pub route: Route,
    /// The target's `synced_to` when it has a native session to go on in.
    #[serde(default)]
    pub since: Option<u64>,
}

/// A route asked for while the thread was busy (`thread.route_requested`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub route: Route,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}

/// One route and the seq it applied from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteAt {
    pub seq: u64,
    pub route: Route,
}

/// The routes a thread ran on, oldest first: the last is the applied one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Routes(Vec<RouteAt>);

impl Routes {
    /// The route the thread runs on now.
    pub fn applied(&self) -> Option<&Route> {
        self.0.last().map(|r| &r.route)
    }

    /// The thread runs on `route` from the entry `seq` on. The same route
    /// again changes nothing.
    pub fn push(&mut self, seq: u64, route: Route) {
        if self.applied() != Some(&route) {
            self.0.push(RouteAt { seq, route });
        }
    }

    /// The route applied at `seq`: the origin of an entry that names
    /// none. `None` before the thread was created.
    pub fn origin_at(&self, seq: u64) -> Option<&Route> {
        let n = self.0.partition_point(|r| r.seq <= seq);
        n.checked_sub(1).map(|i| &self.0[i].route)
    }

    pub fn all(&self) -> &[RouteAt] {
        &self.0
    }
}
