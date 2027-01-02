//! A thread's route: the backend, model and account that run its turns
//! (routes spec 5, 6). The applied route comes from the log alone
//! (`thread.created`, `backend_swapped`, `model_changed`, `route_changed`),
//! so an old entry's origin is the route applied at its seq (spec 10).
//!
//! `thread.set_route` is the one call that changes it (spec 6.2). A
//! change of model on a backend that takes it live applies at once, even
//! mid-turn. Any other change waits while the thread is busy
//! (`route_requested`) and applies when it is not (spec 6.3). A switch to
//! another backend or account cools the outgoing session and logs
//! `route_changed`; the reducer then marks the seed due. The thread tells
//! the catalog after each, so `Selection` follows (`RouteFollower`).
//! Before a switch cools the outgoing session, the full seed is planned
//! and a summary made when it does not fit (6.3 step 2, `summarize.rs`).
//! A switch that needs one waits as `route_requested` too, so the call
//! is answered before the summary runs.
//! `route.before_change` and `route.after_change` come with the plugin
//! hooks.
//!
//! A route that changes the thread's account needs `accounts:use`
//! besides `thread:control` (owner decision, 31 Dec): the account decides
//! whose login and plan pays. Only the person's own windows hold it; it is
//! named-only, so no plugin, agent or `*` device does.

use h7_backend_contract::EffortWhen;
use h7_backend_runtime::Input;
use h7_kernel::store::BoxFuture;
use h7_kernel::{ActorFault, Address, Body, Ctx, Letter, MsgId};
use h7_services_api::errors::ThreadError as SvcError;
use h7_services_api::pb::thread as t;
use h7_services_api::rt::ServiceError;
use prost::Message;
use serde::{Deserialize, Serialize};

use crate::actor::ThreadActor;
use crate::calls::{failed, ok};
use crate::kinds::thread as tk;
use crate::msg::ThreadKind;
use crate::session::BackendState;
use crate::settings::{CARRIED_MODES, DEFAULT_EFFORT, bad, efforts};

/// The mode that asks before each action.
const ASKS: &str = "default";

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

    /// The route on a login: a backend's own id is its main one, and an
    /// added account's is `<backend>.<account>`.
    pub fn on_login(login: &str, model: Option<String>) -> Route {
        let (backend, account) = match login.split_once('.') {
            Some((backend, account)) => (backend, Some(account.to_owned())),
            None => (login, None),
        };
        Route {
            backend: backend.to_owned(),
            model,
            account,
        }
    }

    /// Whether `to` is on another login, with an added account on either
    /// side. Between two backends' own logins only the backend changes.
    pub fn changes_account(&self, to: &Route) -> bool {
        self.login() != to.login() && (self.account.is_some() || to.account.is_some())
    }

    /// The login it runs on, as [`Route::on_login`] takes it.
    pub fn login(&self) -> String {
        match &self.account {
            Some(account) => format!("{}.{account}", self.backend),
            None => self.backend.clone(),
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

    /// The route as people read it: `codex`, `codex gpt-5`, and the
    /// account in brackets.
    pub fn label(&self) -> String {
        let mut out = self.backend.clone();
        if let Some(model) = &self.model {
            out.push(' ');
            out.push_str(model);
        }
        if let Some(account) = &self.account {
            out.push_str(&format!(" ({account})"));
        }
        out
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
    /// Whose login it was made on, as `ThreadState::person`.
    #[serde(default)]
    pub person: u32,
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
    /// Who asked: `person`, `plugin:<name>` or `server`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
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

/// Who asked for a route a thread applies by itself: one that waited and
/// was cleared because it could not apply.
pub const SERVER: &str = "server";
/// Who asked through a client or the catalog.
pub const PERSON: &str = "person";

/// Who asked for a route change, from the caller's address: a plugin by
/// its name, anyone else the person.
pub fn asked_by(from: &Address) -> String {
    match from.pairs().next() {
        Some(("plugin", name)) => format!("plugin:{name}"),
        _ => PERSON.to_owned(),
    }
}

/// Where a thread names the route it runs, or waits for, with its mode
/// and effort, so the catalog's `Selection` follows a change that did not
/// come through `catalog.select` (`catalog.follow_route`, spec 6.5). It
/// must not wait: `catalog.select` holds the catalog's write lock while
/// it waits for this thread.
pub trait RouteFollower: Send + Sync {
    fn follow(&self, thread: &Address, route: &Route, mode: Option<String>, effort: Option<String>);

    /// A turn on `route` ran with a context window of `window` tokens, so
    /// a model the catalog knows no window for takes it (routes spec 7.3).
    fn window(&self, _thread: &Address, _route: &Route, _window: u64) {}

    /// `child` was forked from `thread`, so it starts with the thread's own
    /// setting values (plugin API v3 spec 11.2). Sent once the fork's letter
    /// is sent; the catalog takes it before or after the fork's first route.
    fn forked(&self, _thread: &Address, _child: &Address) {}

    /// What the catalog says of its providers, for a seed: labels, each
    /// model's window and images, and `seed_fill` (routes spec 7.3). It
    /// reads the catalog and never waits for its write lock. Empty when
    /// there is no catalog.
    fn catalog(&self) -> BoxFuture<'_, crate::seed::Catalog> {
        Box::pin(async { crate::seed::Catalog::default() })
    }

    /// The setting `context/max_per_turn` for `thread`: how many context
    /// items its agent may fetch in one turn (plugin API v3 23.3). It
    /// reads the catalog and never waits for its write lock. The default
    /// when there is no catalog.
    fn max_per_turn<'a>(&'a self, _thread: &'a Address) -> BoxFuture<'a, u32> {
        Box::pin(async { crate::context::PULL_ITEMS })
    }
}

/// Tells nobody: a server without a catalog, and tests.
pub struct NoFollower;

impl RouteFollower for NoFollower {
    fn follow(&self, _: &Address, _: &Route, _: Option<String>, _: Option<String>) {}
}

/// A route asked for, with the mode and effort to run it with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    pub route: Route,
    /// Unset: the carry rule (spec 6.3 step 4).
    pub mode: Option<String>,
    /// Unset: the target's default.
    pub effort: Option<String>,
    pub by: String,
    /// The caller holds `accounts:use`, so the route may change the
    /// thread's account.
    pub accounts: bool,
    /// The route must be on the login the thread runs on or waits for.
    pub keep_login: bool,
}

/// What a route request did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moved {
    /// It is the applied route (a pending one cleared).
    Same,
    /// It applied.
    Now,
    /// The thread is busy: it waits.
    Waits,
}

/// A text with spaces around it, or nothing.
fn trimmed(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

impl ThreadActor {
    /// `thread.set_route` (spec 6.2).
    pub(crate) async fn set_route(
        &mut self,
        ctx: &Ctx,
        letter: &Letter,
        req: t::SetRouteRequest,
    ) -> Result<Option<Body>, ActorFault> {
        let Some(asked) = req.route else {
            return Ok(failed(bad(
                "the route is missing",
                "name a route the model list shows",
            )));
        };
        // An empty account names the default login; none keeps the one the
        // thread has.
        let unnamed = asked.account.is_none();
        let route = Route::of(&asked);
        let route = Route {
            backend: route.backend.trim().to_owned(),
            model: trimmed(route.model),
            account: trimmed(route.account),
        };
        // Only a person changes a thread's account, by name. A route that
        // names none keeps the one that waits or runs on its backend, else
        // takes the login last used there.
        let mut route = route;
        if unnamed {
            let waits = self.state.pending_route.as_ref().map(|p| &p.route);
            let mut known = waits.into_iter().chain(self.state.route());
            route.account = match known.find(|r| r.backend == route.backend) {
                Some(has) => has.account.clone(),
                None if self.state.route().is_none() => None,
                None => match self.last_login(&route.backend).await {
                    Ok(login) => Route::on_login(&login, None).account,
                    Err(e) => return Ok(failed(crate::calls::coded(&e))),
                },
            };
        }
        let ask = Ask {
            route,
            mode: trimmed(req.mode),
            effort: trimmed(req.effort),
            by: asked_by(&letter.from),
            accounts: !req.keep_account.unwrap_or(false) && self.holds_accounts(letter),
            keep_login: req.keep_login.unwrap_or(false),
        };
        Ok(match self.route_to(ctx, letter.trace(), ask).await? {
            Ok(moved) => ok(t::SetRouteReply {
                changed: moved != Moved::Same,
                pending: moved == Moved::Waits,
                asked: false,
            }
            .encode_to_vec()),
            Err(e) => failed(e),
        })
    }

    /// Checks `ask`, then applies it, or leaves it waiting while the thread
    /// is busy (spec 6.2 steps 1, 2, 4, 5 and 6).
    pub(crate) async fn route_to(
        &mut self,
        ctx: &Ctx,
        cause: MsgId,
        mut ask: Ask,
    ) -> Result<Result<Moved, ServiceError>, ActorFault> {
        // What the session said since the last drain counts.
        self.drain(ctx).await?;
        self.sync_state().await?;
        let waits = self.state.pending_route.as_ref();
        if let Some(on) = waits.map(|p| &p.route).or(self.state.route())
            && ask.keep_login
            && on.login() != ask.route.login()
        {
            let refused = SvcError::ThreadRouteChanged {
                on: on.label(),
                to: ask.route.label(),
            };
            // The catalog's selection was behind: told, so that the next
            // pick starts from where the thread is.
            let (mode, effort) = match waits {
                Some(p) => (p.mode.clone(), p.effort.clone()),
                None => (self.state.mode.clone(), self.state.effort.clone()),
            };
            self.follow(on, mode, effort);
            return Ok(Err(refused.into()));
        }
        // Another model for a move that waits: who chose its account stays.
        if let Some(by) = waits
            .filter(|p| self.account_waits() && p.route.login() == ask.route.login())
            .and_then(|p| p.by.clone())
        {
            ask.by = by;
        }
        if !ask.accounts && self.moves_account(&ask.route) {
            return Ok(Err(SvcError::ThreadRouteAccount {
                to: ask.route.label(),
            }
            .into()));
        }
        let applied = match self.route_check(&ask.route).await? {
            Ok(applied) => applied,
            Err(e) => return Ok(Err(e)),
        };
        // A thread on its backend's default model runs the model the
        // backend named: asking for that model by id keeps the route.
        let on_default = applied.model.is_none()
            && applied.same_session(&ask.route)
            && ask.route.model.is_some()
            && ask.route.model == self.state.model;
        if ask.route == applied || on_default {
            if self.state.pending_route.is_some() {
                self.log_requested(ctx, &applied, None, None, &ask.by)
                    .await?;
                // The mode and effort asked with it apply here, so the
                // catalog hears the ones the thread runs with now, not the
                // ones from before the pick.
                let refused = self.settings_now(ctx, cause, &ask).await?;
                let (mode, effort) = match &refused {
                    None => self.settings_for(&applied, &ask),
                    Some(_) => (self.state.mode.clone(), self.state.effort.clone()),
                };
                self.follow(&applied, mode, effort);
                if let Some(e) = refused {
                    return Ok(Err(e));
                }
            }
            return Ok(Ok(Moved::Same));
        }
        let kind = applied.change_to(&ask.route);
        if kind == t::RouteChange::Model
            && let Err(e) = self.settings_check(&ask)
        {
            return Ok(Err(e));
        }
        let live = self.takes_model_live(&applied);
        // A model the running session takes live goes now, mid-turn too.
        let now = kind == t::RouteChange::Model && self.hot.is_some() && live;
        // A switch that needs a summary first waits too: the summary can
        // take minutes, longer than a caller waits for this answer. The
        // call is answered, then `settle_route` applies it (routes spec
        // 15.5), and the row shows the route that waits meanwhile.
        let slow = kind != t::RouteChange::Model && self.needs_summary(&ask.route).await?;
        if slow || (!now && self.move_waits(&applied, &ask.route)) {
            let (mode, effort) = self.settings_for(&applied, &ask);
            self.log_requested(
                ctx,
                &ask.route,
                ask.mode.clone(),
                ask.effort.clone(),
                &ask.by,
            )
            .await?;
            self.follow(&ask.route, mode, effort);
            return Ok(Ok(Moved::Waits));
        }
        Ok(self
            .apply_route(ctx, cause, &applied, ask)
            .await?
            .map(|()| Moved::Now))
    }

    /// Whether the caller of `letter` holds `accounts:use`: its grant
    /// verifies and names it (`*` does not cover it).
    pub(crate) fn holds_accounts(&self, letter: &Letter) -> bool {
        self.may_use_accounts(&letter.grant)
    }

    /// Whether `to` changes the thread's account: it runs on another login
    /// than the thread, and one of the two is an added account. While a
    /// move to another account waits, everything but that login does: the
    /// person chose it, so nobody else takes it back.
    fn moves_account(&self, to: &Route) -> bool {
        match &self.state.pending_route {
            Some(p) if self.account_waits() => p.route.login() != to.login(),
            _ => self.state.route().is_some_and(|on| on.changes_account(to)),
        }
    }

    /// A move to another account waits for the thread. What is written
    /// meanwhile is for that account.
    pub(crate) fn account_waits(&self) -> bool {
        let to = self.state.pending_route.as_ref().map(|p| &p.route);
        let on = self.state.route();
        on.zip(to).is_some_and(|(on, to)| on.changes_account(to))
    }

    /// Whether the thread may move to `route`: open, not a mirrored
    /// subagent, a child only to another model, a backend that is here
    /// and on, and a model it lists. The applied route when it may.
    async fn route_check(&self, route: &Route) -> Result<Result<Route, ServiceError>, ActorFault> {
        let Some(created) = &self.state.created else {
            return Ok(Err(self.not_created_error()));
        };
        if created.mirrored {
            return Ok(Err(SvcError::ThreadRouteMirrored.into()));
        }
        if route.backend.is_empty() {
            return Ok(Err(bad(
                "the backend is empty",
                "name a backend the model list shows",
            )));
        }
        let applied = self
            .state
            .route()
            .cloned()
            .unwrap_or_else(|| Route::new(created.backend.clone(), created.model.clone()));
        let switch = !applied.same_session(route);
        if switch && (created.kind != ThreadKind::Thread || created.chain.len() != 1) {
            return Ok(Err(SvcError::ThreadRouteChild.into()));
        }
        let unknown = |why: String| -> ServiceError {
            SvcError::ThreadRouteUnknown {
                what: route.label(),
                why,
            }
            .into()
        };
        match self.deps.host.backend_state(&route.backend) {
            BackendState::On => {}
            BackendState::Off(why) => return Ok(Err(unknown(why))),
            BackendState::Missing => {
                return Ok(Err(unknown(format!(
                    "no backend named {} is installed on this server",
                    route.backend
                ))));
            }
        }
        // A model the picker offers always goes: the catalog lists what the
        // backend itself offered (Claude Code's own list names models its
        // manifest does not). The model the thread runs now always goes:
        // the backend may have named it in its own words.
        let running = applied.backend == route.backend && applied.model == route.model;
        if let Some(model) = &route.model
            && !running
        {
            let known = self.deps.follower.catalog().await;
            let manifest = self.deps.host.manifest(&route.backend);
            if let Some(why) = model_unknown(&known, manifest.as_ref(), &route.backend, model) {
                return Ok(Err(unknown(why)));
            }
        }
        // An account is the user's choice, and gets text of the
        // conversation only once they agreed to that (`account.rs`).
        if switch && let Err(e) = self.may_move(route).await? {
            return Ok(Err(e));
        }
        if let Some(account) = &route.account
            && self.deps.host.logins().is_none()
        {
            return Ok(Err(unknown(format!(
                "{} has no account {account} configured",
                route.backend
            ))));
        }
        if switch && self.history().await?.is_none() {
            return Ok(Err(bad(
                "the thread this one was forked from cannot be read, so its conversation \
                 cannot move",
                "start a new thread on that backend",
            )));
        }
        Ok(Ok(applied))
    }

    /// Whether the running session takes another model without a restart.
    /// One on an added account must know at its start that a model was
    /// chosen, so the first choice restarts it.
    fn takes_model_live(&self, on: &Route) -> bool {
        let first = on.model.is_none() || self.relaunch;
        self.deps.host.manifest(&on.backend).is_none_or(|m| {
            m.capabilities.model_live && !(first && crate::host::model_at_start(&m, &on.login()))
        })
    }

    /// Whether the thread is busy (spec 6.2 step 5): a turn runs or was
    /// asked for, a message sent into the last turn waits for its own, a prompt or approval waits, or a mirrored subagent runs
    /// in its process.
    pub(crate) fn busy(&self) -> bool {
        let subagents = self.hot.is_some()
            && self
                .state
                .children
                .values()
                .any(|c| c.mirrored && c.done.is_none());
        self.state.turn_open
            || self.asked
            || self.waits()
            || subagents
            || !self.asks.is_empty()
            || !self.state.open_prompts.is_empty()
    }

    /// Whether a change of model may take the mode and effort `ask` names:
    /// the checks of `set_mode` and `set_effort`.
    fn settings_check(&self, ask: &Ask) -> Result<(), ServiceError> {
        let mode = ask
            .mode
            .as_ref()
            .filter(|m| self.state.mode.as_ref() != Some(*m));
        if let Some(mode) = mode {
            self.mode_check(mode)?;
        }
        if let Some(effort) = &ask.effort {
            self.effort_check(effort)?;
        }
        Ok(())
    }

    /// The mode and effort the thread runs with on `ask.route`, moving
    /// from `from` (spec 6.3 step 4). A change of model keeps both unless
    /// asked. A switch takes the mode asked for if the target has it, else
    /// the current one if it carries (`CARRIED_MODES`) and the target has
    /// it, else the target's default; and the effort asked for if the
    /// target takes it, else its default.
    pub(crate) fn settings_for(&self, from: &Route, ask: &Ask) -> (Option<String>, Option<String>) {
        let current = self
            .state
            .mode
            .clone()
            .or_else(|| self.state.created.as_ref().and_then(|c| c.mode.clone()));
        if from.same_session(&ask.route) {
            let mode = ask.mode.clone().or(current);
            let effort = match ask.effort.as_deref() {
                Some(DEFAULT_EFFORT) => None,
                Some(e) => Some(e.to_owned()),
                None => self.state.effort.clone(),
            };
            return (mode, effort);
        }
        let target = self.deps.host.manifest(&ask.route.backend);
        let has = |mode: &String| {
            target.as_ref().is_none_or(|t| {
                t.modes.is_empty() || t.modes.iter().any(|s| s.id == *mode && !s.bypass)
            })
        };
        let carried = current.filter(|m| CARRIED_MODES.contains(&m.as_str()));
        // An account's own settings must not choose a mode that asks less.
        let accounts = from.account.is_some() || ask.route.account.is_some();
        let asks = (accounts
            && target
                .as_ref()
                .is_some_and(|t| t.modes.iter().any(|m| m.id == ASKS)))
        .then(|| ASKS.to_owned());
        let mode = ask
            .mode
            .clone()
            .filter(has)
            .or(carried.filter(has))
            .or(asks);
        // Between accounts of one backend the effort stays.
        let stays = (from.backend == ask.route.backend)
            .then(|| self.state.effort.clone())
            .flatten();
        let effort = ask
            .effort
            .clone()
            .or(stays)
            .filter(|e| e != DEFAULT_EFFORT)
            .filter(|e| {
                target.as_ref().is_none_or(|t| {
                    let known = efforts(t);
                    t.capabilities.effort != EffortWhen::None
                        && (known.is_empty() || known.contains(e))
                })
            });
        (mode, effort)
    }

    /// Applies `ask` now (spec 6.3 steps 1 to 4 and 6). A change of model
    /// goes on in the same native session: live when the backend takes it
    /// live, else the next message restarts the session, resuming it. A
    /// switch plans the seed and has the outgoing model summarize what
    /// does not fit, then cools the outgoing session, keeps its warm state
    /// by its route, and logs `route_changed`; the reducer marks the seed
    /// due.
    pub(crate) async fn apply_route(
        &mut self,
        ctx: &Ctx,
        cause: MsgId,
        from: &Route,
        ask: Ask,
    ) -> Result<Result<(), ServiceError>, ActorFault> {
        let kind = from.change_to(&ask.route);
        if kind == t::RouteChange::Model {
            // A mode or effort the backend refuses refuses the whole call,
            // before anything changes.
            if let Err(e) = self.settings_check(&ask) {
                return Ok(Err(e));
            }
            let live = self.takes_model_live(from);
            match (self.hot.is_some(), ask.route.model.clone()) {
                (true, Some(model)) if live => {
                    let input = Input::SetModel { model };
                    if let Err(e) = self.send_live(input, cause, "model").await {
                        return Ok(Err(e));
                    }
                }
                // The backend's default model takes a new launch.
                (true, _) => self.relaunch = true,
                (false, _) => {}
            }
            let effort = self.state.effort.clone();
            self.log_changed(ctx, &ask.route, from, kind, &ask.by, None, effort)
                .await?;
            // Only the running session can still refuse a mode or
            // effort now.
            let refused = self.settings_now(ctx, cause, &ask).await?;
            // A mode sent to the running session is logged only once the
            // backend reports it, so the state still has the old one: the
            // catalog hears the mode and effort just applied, as on the
            // same route, or its Selection keeps the mode from before.
            let (mode, effort) = match &refused {
                None => self.settings_for(from, &ask),
                Some(_) => (self.state.mode.clone(), self.state.effort.clone()),
            };
            self.follow(&ask.route, mode, effort);
            return Ok(refused.map_or(Ok(()), Err));
        }
        // The mode and effort from before the summary turn: it runs in
        // the read-only mode, and the switch back may not be logged yet.
        let (mode, effort) = self.settings_for(from, &ask);
        // Step 2, while the outgoing session can still write a summary.
        self.plan_seed(ctx, from, &ask.route).await?;
        if let Err(left) = self.stop_to_move(ctx).await {
            return Ok(Err(self.left_open(left)));
        }
        // The outgoing session's warm state waits under its route, so a
        // quick switch back resumes it; the target's comes back.
        if let Some(warm) = self.warm.take() {
            self.parked.insert(from.key(), warm);
        }
        self.warm = self.parked.remove(&ask.route.key());
        self.relaunch = false;
        let also = self.moved_accounts(from, &ask.route, mode.as_deref()).await;
        self.returning = false;
        self.login_refused = false;
        self.log_changed(ctx, &ask.route, from, kind, &ask.by, mode, effort)
            .await?;
        // Another agent shows in the route itself. Another account also
        // tells who gets the conversation.
        if from.account.is_some() || ask.route.account.is_some() {
            let since = self.state.handoff_since();
            let handed = self.to_send(since).await?.unwrap_or(false);
            let mut text =
                crate::moves::moved_notice(&self.backend_name(), since.is_some(), handed);
            for line in also {
                text = format!("{text} {line}");
            }
            self.tell(ctx, text).await?;
        }
        self.follow(
            &ask.route,
            self.state.mode.clone(),
            self.state.effort.clone(),
        );
        Ok(Ok(()))
    }

    /// The mode and effort `ask` names, applied as `set_mode` and
    /// `set_effort` do; the first one refused, if any.
    async fn settings_now(
        &mut self,
        ctx: &Ctx,
        cause: MsgId,
        ask: &Ask,
    ) -> Result<Option<ServiceError>, ActorFault> {
        let mut refused = None;
        let mode = ask
            .mode
            .clone()
            .filter(|m| self.state.mode.as_ref() != Some(m));
        if let Some(mode) = mode {
            refused = self.mode_now(ctx, cause, &mode).await?.err();
        }
        if let (None, Some(effort)) = (&refused, &ask.effort) {
            refused = self.effort_now(ctx, cause, effort).await?.err();
        }
        Ok(refused)
    }

    /// Applies the route that waited, once the thread is not busy (spec
    /// 6.3): after its turn ends, its last prompt closes, its last mirrored
    /// subagent ends, or a restart. The queue held for it goes on, now on
    /// the new route. One that can no longer apply (its backend went off,
    /// the end of the conversation could not be saved) is cleared, and
    /// the thread says why.
    pub(crate) async fn settle_route(&mut self, ctx: &Ctx) -> Result<(), ActorFault> {
        let waits = self.state.pending_route.is_some() || self.held;
        if self.state.created.is_none() || !waits {
            return Ok(());
        }
        // What the session said since the last drain counts.
        self.drain(ctx).await?;
        self.sync_state().await?;
        let to = self.state.pending_route.as_ref().map(|p| &p.route);
        let waits = match (self.state.route(), to) {
            (Some(on), Some(to)) => self.move_waits(on, to),
            _ => self.busy(),
        };
        if waits {
            return Ok(());
        }
        if let Some(p) = self.state.pending_route.clone() {
            let ask = Ask {
                route: p.route,
                mode: p.mode,
                effort: p.effort,
                by: p.by.unwrap_or_else(|| SERVER.to_owned()),
                // Its account was checked when it was asked for.
                accounts: true,
                keep_login: false,
            };
            let done = match self.route_check(&ask.route).await? {
                // The backend moved there by itself: nothing waits.
                Ok(from) if from == ask.route => {
                    self.log_requested(ctx, &from, None, None, SERVER).await?;
                    self.follow(&from, self.state.mode.clone(), self.state.effort.clone());
                    Ok(())
                }
                Ok(from) => {
                    self.apply_route(ctx, MsgId::generate(), &from, ask.clone())
                        .await?
                }
                Err(e) => Err(e),
            };
            if let Err(e) = done {
                self.route_failed(ctx, &ask, e).await?;
            }
        }
        if self.held && self.state.pending_route.is_none() && !self.asked {
            self.held = false;
            let _ = self.send_next(ctx, MsgId::generate()).await?;
        }
        Ok(())
    }

    /// A route that waited could not apply, or applied without its mode or
    /// effort: no route waits any more, and the thread says why.
    async fn route_failed(
        &mut self,
        ctx: &Ctx,
        ask: &Ask,
        e: ServiceError,
    ) -> Result<(), ActorFault> {
        let to = ask.route.label();
        // What was written for the other account does not go to this one.
        let kept = self.account_waits() && !self.state.queue.is_empty();
        let text = if self.state.route() == Some(&ask.route) {
            format!("This thread is on {to} now, but {}: {}.", e.message, e.next)
        } else {
            // Before the route is dropped: after a stop in between, a route
            // that still waits keeps them, and so does this.
            if kept {
                let mut queue = self.state.queue.clone();
                queue.hold_all();
                self.log_queue(ctx, queue).await?;
            }
            if let Some(applied) = self.state.route().cloned() {
                self.log_requested(ctx, &applied, None, None, SERVER)
                    .await?;
                self.follow(&applied, self.state.mode.clone(), self.state.effort.clone());
            }
            let mut text = format!(
                "The move to {to} did not happen: {}. {}.",
                e.message, e.next
            );
            if kept {
                text.push_str(" The messages that wait were not sent.");
            }
            text
        };
        self.tell(ctx, text).await
    }

    async fn log_requested(
        &mut self,
        ctx: &Ctx,
        route: &Route,
        mode: Option<String>,
        effort: Option<String>,
        by: &str,
    ) -> Result<(), ActorFault> {
        let ev = t::RouteRequestedEvent {
            route: Some(route.to_pb()),
            by: by.to_owned(),
            mode,
            effort,
        };
        self.append(ctx, tk::ROUTE_REQUESTED, ev.encode_to_vec())
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn log_changed(
        &mut self,
        ctx: &Ctx,
        to: &Route,
        from: &Route,
        kind: t::RouteChange,
        by: &str,
        mode: Option<String>,
        effort: Option<String>,
    ) -> Result<(), ActorFault> {
        let ev = t::RouteChangedEvent {
            route: Some(to.to_pb()),
            from: Some(from.to_pb()),
            kind: kind as i32,
            by: by.to_owned(),
            mode,
            effort,
            fresh: None,
        };
        self.append(ctx, tk::ROUTE_CHANGED, ev.encode_to_vec())
            .await
    }

    /// Tells the catalog, without waiting for it.
    pub(crate) fn follow(&self, route: &Route, mode: Option<String>, effort: Option<String>) {
        self.deps.follower.follow(&self.me, route, mode, effort);
    }
}

/// Why `backend` cannot run `model`, or `None` when it can. A model goes
/// when the catalog lists it for the backend (what the picker shows: the
/// backend's own offer) or the manifest does. With neither list, the live
/// session checks (Codex lists its models only once it runs).
pub(crate) fn model_unknown(
    catalog: &crate::seed::Catalog,
    manifest: Option<&h7_backend_contract::BackendManifest>,
    backend: &str,
    model: &str,
) -> Option<String> {
    let offered = catalog
        .providers
        .iter()
        .find(|p| p.id == backend)
        .map(|p| p.models.as_slice())
        .unwrap_or_default();
    let listed = manifest.map(|m| m.models.as_slice()).unwrap_or_default();
    if offered.is_empty() && listed.is_empty() {
        return None;
    }
    if offered.iter().any(|m| m.id == model) || listed.iter().any(|m| m.id == model) {
        return None;
    }
    let name = manifest.map_or(backend, |m| m.backend.name.as_str());
    Some(format!("{name} has no model {model}"))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use h7_backend_contract::BackendManifest;
    use h7_services_api::pb::catalog as c;

    use super::model_unknown;
    use crate::seed::Catalog;

    /// Claude's manifest lists opus, sonnet and haiku.
    fn claude() -> BackendManifest {
        let mut toml = String::from(
            "[backend]\nid = \"claude\"\nname = \"Claude Code\"\nkind = \"cli\"\n\
             protocol = \"p\"\n",
        );
        for id in ["opus", "sonnet", "haiku"] {
            toml.push_str(&format!(
                "\n[[models]]\nid = \"{id}\"\nname = \"{id}\"\ncontext = 1000\nmax_output = 100\n"
            ));
        }
        BackendManifest::parse(&toml).unwrap()
    }

    /// The catalog as Claude Code's own answer fills it.
    fn offered(ids: &[&str]) -> Catalog {
        Catalog {
            providers: vec![c::ProviderSetEvent {
                id: "claude".into(),
                models: ids
                    .iter()
                    .map(|id| c::ModelEntry {
                        id: (*id).into(),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            }],
            fill: None,
        }
    }

    #[test]
    fn every_model_the_picker_offers_can_be_picked() {
        let catalog = offered(&["default", "opus", "fable", "sonnet", "haiku"]);
        let m = claude();
        for id in ["default", "opus", "fable", "sonnet", "haiku"] {
            assert_eq!(
                model_unknown(&catalog, Some(&m), "claude", id),
                None,
                "{id}"
            );
        }
    }

    #[test]
    fn the_manifest_list_still_counts_before_the_backend_answers() {
        let m = claude();
        assert_eq!(
            model_unknown(&Catalog::default(), Some(&m), "claude", "opus"),
            None
        );
        assert_eq!(
            model_unknown(&Catalog::default(), Some(&m), "claude", "fable").as_deref(),
            Some("Claude Code has no model fable")
        );
    }

    #[test]
    fn a_model_neither_list_names_is_refused() {
        let catalog = offered(&["opus", "fable"]);
        assert_eq!(
            model_unknown(&catalog, Some(&claude()), "claude", "nope").as_deref(),
            Some("Claude Code has no model nope")
        );
    }

    #[test]
    fn with_no_list_the_session_checks() {
        assert_eq!(
            model_unknown(&Catalog::default(), None, "codex", "gpt-x"),
            None
        );
    }
}
