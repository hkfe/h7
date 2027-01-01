//! A thread's model, mode and effort (`thread.toml` `set_model`,
//! `set_mode`, `set_effort`), as 0.5 changed them:
//!
//! - **Mode.** A running session that switches modes live switches now;
//!   a thread that is not running logs the change, and its next session
//!   starts with it. One that takes the mode only at launch restarts its
//!   session before the next message. A mode the manifest marks `bypass` (it runs every tool
//!   without asking) is refused: it needs the person's consent, which no
//!   client asks for yet.
//! - **Effort.** Always logged (`thread.effort_changed`, no backend
//!   reports it). A backend that takes it per turn gets it now; one that
//!   takes it at launch (Claude), or a change back to the default,
//!   restarts the session, resuming the chat, before the next message,
//!   never in a turn.
//!
//! - **Model and backend** (`set_model`, `swap_backend`): deprecated
//!   aliases of `thread.set_route` (`route.rs`, routes spec 6.2). Each
//!   builds a route from the applied one (`set_model` from the one that
//!   waits, if one does). A change of model goes live on a
//!   running session that takes it so; a move to another backend waits
//!   while the thread is busy, and `swap_backend` answers `swapped` for it
//!   too, so a caller does not go on to set a model on the old backend.
//!   The next message to a backend the thread moved to carries the
//!   conversation as a seed (`seed/`, routes spec 7.2); a backend it was
//!   on before goes on in its earlier chat and gets only what it missed,
//!   when that fits. A backend that is off is refused with how to turn it
//!   on.
//!
//!   It names a provider, never an account: a provider with accounts goes
//!   on with the login the thread was on last there, and one the thread
//!   was never on with its only login. Nothing is chosen for the user
//!   (`account.rs`).
//!
//! A mirrored subagent runs on its parent's CLI: it is refused.

use h7_backend_contract::{BackendManifest, EffortWhen};
use h7_backend_runtime::Input;
use h7_kernel::{ActorFault, Body, Ctx, Letter, MsgId};
use h7_services_api::rt::ServiceError;
use h7_services_api::{pb, rt};
use prost::Message;

use crate::ThreadError;
use crate::actor::ThreadActor;
use crate::calls::{coded, failed, ok};
use crate::codes;
use crate::kinds::backend::stored;
use crate::kinds::thread as tk;
use crate::msg::ThreadKind;
use crate::route::{Ask, Moved, Route, asked_by};
use crate::session::BackendState;
use crate::state::Created;

/// The modes a swap carries to the new backend (0.5): any other one,
/// which could allow more there, goes back to the backend's default.
pub const CARRIED_MODES: [&str; 3] = ["default", "acceptEdits", "plan"];

/// The effort that clears a set one (the backend's own default).
pub const DEFAULT_EFFORT: &str = "default";

/// `h7/bad_argument` with `message` and `next`.
pub(crate) fn bad(message: impl Into<String>, next: &str) -> ServiceError {
    // The plugin runtime owns the code; the text is shared.
    ServiceError::new(h7_errors::codes::BAD_ARGUMENT.as_str(), message, next)
}

fn bad_argument(message: impl Into<String>, next: &str) -> Option<Body> {
    failed(bad(message, next))
}

/// The answer to a setting call: its empty reply, or its error.
fn answered(done: Result<(), ServiceError>, reply: Vec<u8>) -> Option<Body> {
    match done {
        Ok(()) => ok(reply),
        Err(e) => failed(e),
    }
}

/// The efforts `manifest` lists: its own and its models', in order, once.
pub fn efforts(manifest: &BackendManifest) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let models = manifest.models.iter().flat_map(|m| m.efforts.iter());
    for e in manifest.capabilities.efforts.iter().chain(models) {
        if !out.contains(e) {
            out.push(e.clone());
        }
    }
    out
}

impl ThreadActor {
    /// The thread's creation, or the answer for a thread that cannot
    /// change its settings: not created, or a mirrored subagent.
    pub(crate) fn settable(&self) -> Result<Created, Option<Body>> {
        self.settable_now().map_err(failed)
    }

    pub(crate) fn settable_now(&self) -> Result<Created, ServiceError> {
        let Some(created) = self.state.created.clone() else {
            return Err(self.not_created_error());
        };
        if created.mirrored {
            return Err(bad(
                "a subagent runs with its parent's settings",
                "change the settings of the thread that started it",
            ));
        }
        Ok(created)
    }

    pub(crate) fn not_created_error(&self) -> ServiceError {
        coded(&ThreadError::NotCreated {
            addr: self.me.clone(),
        })
    }

    /// Sends one live setting to the running session. The refusal comes
    /// back as the call's error, and nothing is logged.
    pub(crate) async fn send_live(
        &self,
        input: Input,
        cause: MsgId,
        what: &str,
    ) -> Result<(), ServiceError> {
        let Some(hot) = &self.hot else {
            return Ok(());
        };
        hot.send(input, Some(cause)).await.map_err(|e| {
            rt::ServiceError::new(
                e.code(),
                format!("the running session did not take the {what}: {e}"),
                "pick another value, or send a message and try again when the turn ends",
            )
        })
    }

    /// `thread.set_model`: the applied route with this model, or the one
    /// that waits.
    pub(crate) async fn set_model(
        &mut self,
        ctx: &Ctx,
        letter: &Letter,
        model: &str,
    ) -> Result<Option<Body>, ActorFault> {
        if let Err(answer) = self.settable() {
            return Ok(answer);
        }
        let model = model.trim();
        if model.is_empty() {
            return Ok(bad_argument(
                "the model is empty",
                "name a model the model list shows",
            ));
        }
        let Some(applied) = self.state.route().cloned() else {
            return Ok(self.not_created());
        };
        // A route that waits is the one the model goes with: the pick
        // replaces it, with its mode and effort (spec 6.2).
        let (base, mode, effort) = match self.state.pending_route.clone() {
            Some(p) => (p.route, p.mode, p.effort),
            None => (applied, None, None),
        };
        let ask = Ask {
            route: Route {
                model: Some(model.to_owned()),
                ..base
            },
            mode,
            effort,
            by: asked_by(&letter.from),
            accounts: self.holds_accounts(letter),
            keep_login: false,
        };
        let done = self.route_to(ctx, letter.trace(), ask).await?.map(|_| ());
        Ok(answered(done, pb::thread::SetModelReply {}.encode_to_vec()))
    }

    /// `thread.set_mode`.
    pub(crate) async fn set_mode(
        &mut self,
        ctx: &Ctx,
        cause: MsgId,
        mode: &str,
    ) -> Result<Option<Body>, ActorFault> {
        let done = self.mode_now(ctx, cause, mode).await?;
        Ok(answered(done, pb::thread::SetModeReply {}.encode_to_vec()))
    }

    /// Whether the thread may switch to `mode`: the backend it runs on
    /// has it, and it is not a bypass mode.
    pub(crate) fn mode_check(&self, mode: &str) -> Result<(), ServiceError> {
        let created = self.settable_now()?;
        let mode = mode.trim();
        if mode.is_empty() {
            return Err(bad("the mode is empty", "name a mode the mode list shows"));
        }
        let Some(m) = self.deps.host.manifest(&created.backend) else {
            return Ok(());
        };
        match m.modes.iter().find(|s| s.id == mode) {
            Some(spec) if spec.bypass => Err(bad(
                format!("{} runs every tool without asking", spec.name),
                "pick a mode that asks first; H7 does not switch a thread into this one",
            )),
            Some(_) => Ok(()),
            // A backend whose manifest lists no modes (an ACP agent
            // reports its own) checks the mode itself.
            None if m.modes.is_empty() => Ok(()),
            None => {
                let ids: Vec<&str> = m.modes.iter().map(|s| s.id.as_str()).collect();
                Err(bad(
                    format!("{} has no mode {mode}", m.backend.name),
                    &format!("pick one of: {}", ids.join(", ")),
                ))
            }
        }
    }

    /// Switches the mode: live, at the next launch, or refused.
    pub(crate) async fn mode_now(
        &mut self,
        ctx: &Ctx,
        cause: MsgId,
        mode: &str,
    ) -> Result<Result<(), ServiceError>, ActorFault> {
        let created = match self.settable_now() {
            Ok(c) => c,
            Err(e) => return Ok(Err(e)),
        };
        if let Err(e) = self.mode_check(mode) {
            return Ok(Err(e));
        }
        let mode = mode.trim();
        let manifest = self.deps.host.manifest(&created.backend);
        let live = manifest.as_ref().is_none_or(|m| m.capabilities.mode_live);
        if self.hot.is_some() && live {
            let input = Input::SetMode {
                mode: mode.to_owned(),
            };
            return Ok(self.send_live(input, cause, "mode").await);
        }
        if self.hot.is_some() {
            self.relaunch = true;
        }
        if self.state.mode.as_deref() != Some(mode) {
            let ev = pb::thread::ModeChangedEvent {
                mode: mode.to_owned(),
            };
            self.append(ctx, stored::MODE_CHANGED, ev.encode_to_vec())
                .await?;
        }
        Ok(Ok(()))
    }

    /// `thread.set_effort`: `default` (or empty) clears it.
    pub(crate) async fn set_effort(
        &mut self,
        ctx: &Ctx,
        cause: MsgId,
        effort: &str,
    ) -> Result<Option<Body>, ActorFault> {
        let done = self.effort_now(ctx, cause, effort).await?;
        Ok(answered(
            done,
            pb::thread::SetEffortReply {}.encode_to_vec(),
        ))
    }

    /// Whether the backend the thread runs on takes `effort`. `default`
    /// (or empty) always goes.
    pub(crate) fn effort_check(&self, effort: &str) -> Result<(), ServiceError> {
        let created = self.settable_now()?;
        let effort = effort.trim();
        if effort.is_empty() || effort == DEFAULT_EFFORT {
            return Ok(());
        }
        let Some(m) = self.deps.host.manifest(&created.backend) else {
            return Ok(());
        };
        if m.capabilities.effort == EffortWhen::None {
            return Err(bad(
                format!("{} takes no effort; only default", m.backend.name),
                "leave the effort at default",
            ));
        }
        // An empty list: the backend's live catalog has them per model
        // (Codex), so the session checks.
        let known = efforts(&m);
        if !known.is_empty() && !known.iter().any(|e| e == effort) {
            return Err(bad(
                format!(
                    "effort is default or one of {}, not {effort}",
                    known.join(", ")
                ),
                "pick an effort the effort list shows",
            ));
        }
        Ok(())
    }

    /// Sets the effort: per turn, at the next launch, or refused.
    pub(crate) async fn effort_now(
        &mut self,
        ctx: &Ctx,
        cause: MsgId,
        effort: &str,
    ) -> Result<Result<(), ServiceError>, ActorFault> {
        let created = match self.settable_now() {
            Ok(c) => c,
            Err(e) => return Ok(Err(e)),
        };
        if let Err(e) = self.effort_check(effort) {
            return Ok(Err(e));
        }
        let effort = match effort.trim() {
            "" => DEFAULT_EFFORT,
            e => e,
        };
        let when = self
            .deps
            .host
            .manifest(&created.backend)
            .map(|m| m.capabilities.effort);
        let wanted = (effort != DEFAULT_EFFORT).then(|| effort.to_owned());
        if self.state.effort == wanted {
            return Ok(Ok(()));
        }
        // Back to the default: only a new launch without one gives it,
        // whatever the backend.
        let at_launch = wanted.is_none() || when == Some(EffortWhen::AtLaunch);
        if self.hot.is_some() && at_launch {
            self.relaunch = true;
        } else if self.hot.is_some() {
            let input = Input::SetEffort {
                effort: effort.to_owned(),
            };
            if let Err(e) = self.send_live(input, cause, "effort").await {
                return Ok(Err(e));
            }
        }
        let ev = pb::thread::EffortChangedEvent {
            effort: wanted.unwrap_or_default(),
        };
        self.append(ctx, tk::EFFORT_CHANGED, ev.encode_to_vec())
            .await?;
        Ok(Ok(()))
    }

    /// `thread.swap_backend`: the route to `backend` with the model asked
    /// for. `swapped` is true when the thread moved there or will once its
    /// turn ends; false when it is on that backend already (a model asked
    /// for then changes the model).
    pub(crate) async fn swap_backend(
        &mut self,
        ctx: &Ctx,
        letter: &Letter,
        req: pb::thread::SwapBackendRequest,
    ) -> Result<Option<Body>, ActorFault> {
        let created = match self.settable() {
            Ok(c) => c,
            Err(answer) => return Ok(answer),
        };
        let backend = req.backend.trim().to_owned();
        let model = req
            .model
            .map(|m| m.trim().to_owned())
            .filter(|m| !m.is_empty());
        if backend.is_empty() {
            return Ok(bad_argument(
                "the backend is empty",
                "name a backend the model list shows",
            ));
        }
        let Some(applied) = self.state.route().cloned() else {
            return Ok(self.not_created());
        };
        let reply = |swapped| pb::thread::SwapBackendReply { swapped }.encode_to_vec();
        let by = asked_by(&letter.from);
        let accounts = self.holds_accounts(letter);
        if backend == applied.backend {
            // The same backend, whose other account waits: that move is
            // `/account`'s to change, so only a model asked for changes it.
            let waits = (self.state.pending_route.clone())
                .filter(|p| p.route.backend == backend && self.account_waits());
            if let Some(waits) = waits {
                let Some(model) = model else {
                    return Ok(ok(reply(false)));
                };
                let ask = Ask {
                    route: Route {
                        model: Some(model),
                        ..waits.route
                    },
                    mode: waits.mode,
                    effort: waits.effort,
                    by,
                    accounts,
                    keep_login: false,
                };
                let done = self.route_to(ctx, letter.trace(), ask).await?.map(|_| ());
                return Ok(answered(done, reply(false)));
            }
            // Only a model asked for changes; asking for the applied route
            // clears one that waits.
            let ask = Ask {
                route: Route {
                    model: model.or(applied.model.clone()),
                    ..applied
                },
                mode: None,
                effort: None,
                by,
                accounts,
                keep_login: false,
            };
            let done = self.route_to(ctx, letter.trace(), ask).await?.map(|_| ());
            return Ok(answered(done, reply(false)));
        }
        // `thread:control` is enough for this call: an account is chosen
        // with `/account`.
        if backend.contains('.') {
            return Ok(bad_argument(
                "an account is no backend",
                "type /account to change it",
            ));
        }
        // 0.5's refusals, kept for its callers.
        if created.kind != ThreadKind::Thread || created.chain.len() != 1 {
            return Ok(bad_argument(
                "only a top-level thread can move to another backend",
                "start a new thread on that backend",
            ));
        }
        let target = match self.last_login(&backend).await {
            Ok(login) => login,
            Err(e) => return Ok(failed(coded(&e))),
        };
        match self.deps.host.backend_state(&backend) {
            BackendState::On => {}
            BackendState::Off(why) => {
                return Ok(failed(rt::ServiceError::new(
                    codes::THREAD_SESSION_FAILED,
                    format!("{backend} is off: {why}"),
                    why,
                )));
            }
            BackendState::Missing => {
                return Ok(failed(rt::ServiceError::new(
                    codes::THREAD_SESSION_FAILED,
                    format!("no backend named {backend} is installed on this server"),
                    codes::next_step(codes::THREAD_SESSION_FAILED),
                )));
            }
        }
        let ask = Ask {
            route: Route::on_login(&target, model),
            mode: None,
            effort: None,
            by,
            accounts,
            keep_login: false,
        };
        Ok(match self.route_to(ctx, letter.trace(), ask).await? {
            Ok(moved) => ok(reply(moved != Moved::Same)),
            Err(e) => failed(e),
        })
    }
}
