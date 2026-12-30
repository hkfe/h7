//! A thread's model, mode and effort (`thread.toml` `set_model`,
//! `set_mode`, `set_effort`), as 0.5 changed them:
//!
//! - **Model.** A running session switches now (each backend reports the
//!   change, which it records as `thread.model_changed`); a thread that
//!   is not running logs the change, and its next session starts with it.
//! - **Mode.** The same, for a backend that switches modes live. One that
//!   takes the mode only at launch restarts its session before the next
//!   message. A mode the manifest marks `bypass` (it runs every tool
//!   without asking) is refused: it needs the person's consent, which no
//!   client asks for yet.
//! - **Effort.** Always logged (`thread.effort_changed`, no backend
//!   reports it). A backend that takes it per turn gets it now; one that
//!   takes it at launch (Claude), or a change back to the default,
//!   restarts the session, resuming the chat, before the next message,
//!   never in a turn.
//!
//! - **Backend** (`swap_backend`, 0.5's hotswap in short): between turns,
//!   the running session stops and `thread.backend_swapped` names the new
//!   backend, the model asked for and the mode if it carries (`default`,
//!   `acceptEdits` and `plan` do, when the new backend has it). The
//!   effort goes back to default. Each message to the new backend carries
//!   the conversation so far (`handoff.rs`) until a turn that got it
//!   completes; a backend the thread was on before goes on in its earlier
//!   chat and gets only what it missed (`ThreadState::earlier`). A
//!   `thread.notice` says which, in 0.5's words. A backend that is off is
//!   refused with how to turn it on.
//!
//! A mirrored subagent runs on its parent's CLI: it is refused.

use h7_backend_contract::{BackendManifest, EffortWhen};
use h7_backend_runtime::Input;
use h7_kernel::{ActorFault, Body, Ctx, MsgId};
use h7_services_api::{pb, rt};
use prost::Message;

use crate::actor::ThreadActor;
use crate::calls::{failed, ok};
use crate::codes;
use crate::kinds::backend::stored;
use crate::kinds::thread as tk;
use crate::msg::ThreadKind;
use crate::session::BackendState;
use crate::state::Created;

/// The modes a swap carries to the new backend (0.5): any other one,
/// which could allow more there, goes back to the backend's default.
pub const CARRIED_MODES: [&str; 3] = ["default", "acceptEdits", "plan"];

/// The effort that clears a set one (the backend's own default).
pub const DEFAULT_EFFORT: &str = "default";

fn bad_argument(message: impl Into<String>, next: &str) -> Option<Body> {
    failed(
        // The plugin runtime owns the code; the text is shared.
        rt::ServiceError::new(h7_errors::codes::BAD_ARGUMENT.as_str(), message, next),
    )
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
        let Some(created) = self.state.created.clone() else {
            return Err(self.not_created());
        };
        if created.mirrored {
            return Err(bad_argument(
                "a subagent runs with its parent's settings",
                "change the settings of the thread that started it",
            ));
        }
        Ok(created)
    }

    /// Sends one live setting to the running session. The refusal comes
    /// back as the call's error, and nothing is logged.
    async fn send_live(&self, input: Input, cause: MsgId, what: &str) -> Result<(), Option<Body>> {
        let Some(hot) = &self.hot else {
            return Ok(());
        };
        hot.send(input, Some(cause)).await.map_err(|e| {
            failed(rt::ServiceError::new(
                e.code(),
                format!("the running session did not take the {what}: {e}"),
                "pick another value, or send a message and try again when the turn ends",
            ))
        })
    }

    /// `thread.set_model`.
    pub(crate) async fn set_model(
        &mut self,
        ctx: &Ctx,
        cause: MsgId,
        model: &str,
    ) -> Result<Option<Body>, ActorFault> {
        let created = match self.settable() {
            Ok(c) => c,
            Err(answer) => return Ok(answer),
        };
        let model = model.trim();
        if model.is_empty() {
            return Ok(bad_argument(
                "the model is empty",
                "name a model the model list shows",
            ));
        }
        let manifest = self.deps.host.manifest(&created.backend);
        let live = manifest.as_ref().is_none_or(|m| m.capabilities.model_live);
        if self.hot.is_some() && live {
            let input = Input::SetModel {
                model: model.to_owned(),
            };
            if let Err(answer) = self.send_live(input, cause, "model").await {
                return Ok(answer);
            }
            // The session records the change when the backend makes it.
            return Ok(ok(pb::thread::SetModelReply {}.encode_to_vec()));
        }
        if self.hot.is_some() {
            self.relaunch = true;
        }
        if self.state.model.as_deref() != Some(model) {
            let ev = pb::thread::ModelChangedEvent {
                model: model.to_owned(),
            };
            self.append(ctx, stored::MODEL_CHANGED, ev.encode_to_vec())
                .await?;
        }
        Ok(ok(pb::thread::SetModelReply {}.encode_to_vec()))
    }

    /// `thread.set_mode`.
    pub(crate) async fn set_mode(
        &mut self,
        ctx: &Ctx,
        cause: MsgId,
        mode: &str,
    ) -> Result<Option<Body>, ActorFault> {
        let created = match self.settable() {
            Ok(c) => c,
            Err(answer) => return Ok(answer),
        };
        let mode = mode.trim();
        if mode.is_empty() {
            return Ok(bad_argument(
                "the mode is empty",
                "name a mode the mode list shows",
            ));
        }
        let manifest = self.deps.host.manifest(&created.backend);
        if let Some(m) = &manifest {
            match m.modes.iter().find(|s| s.id == mode) {
                Some(spec) if spec.bypass => {
                    return Ok(bad_argument(
                        format!("{} runs every tool without asking", spec.name),
                        "pick a mode that asks first; H7 does not switch a thread into this one",
                    ));
                }
                Some(_) => {}
                // A backend whose manifest lists no modes (an ACP agent
                // reports its own) checks the mode itself.
                None if m.modes.is_empty() => {}
                None => {
                    let ids: Vec<&str> = m.modes.iter().map(|s| s.id.as_str()).collect();
                    return Ok(bad_argument(
                        format!("{} has no mode {mode}", m.backend.name),
                        &format!("pick one of: {}", ids.join(", ")),
                    ));
                }
            }
        }
        let live = manifest.as_ref().is_none_or(|m| m.capabilities.mode_live);
        if self.hot.is_some() && live {
            let input = Input::SetMode {
                mode: mode.to_owned(),
            };
            if let Err(answer) = self.send_live(input, cause, "mode").await {
                return Ok(answer);
            }
            return Ok(ok(pb::thread::SetModeReply {}.encode_to_vec()));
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
        Ok(ok(pb::thread::SetModeReply {}.encode_to_vec()))
    }

    /// `thread.set_effort`: `default` (or empty) clears it.
    pub(crate) async fn set_effort(
        &mut self,
        ctx: &Ctx,
        cause: MsgId,
        effort: &str,
    ) -> Result<Option<Body>, ActorFault> {
        let created = match self.settable() {
            Ok(c) => c,
            Err(answer) => return Ok(answer),
        };
        let effort = match effort.trim() {
            "" => DEFAULT_EFFORT,
            e => e,
        };
        let manifest = self.deps.host.manifest(&created.backend);
        let when = manifest.as_ref().map(|m| m.capabilities.effort);
        if let Some(m) = &manifest
            && effort != DEFAULT_EFFORT
        {
            let known = efforts(m);
            if when == Some(EffortWhen::None) {
                return Ok(bad_argument(
                    format!("{} takes no effort; only default", m.backend.name),
                    "leave the effort at default",
                ));
            }
            // An empty list: the backend's live catalog has them per model
            // (Codex), so the session checks.
            if !known.is_empty() && !known.iter().any(|e| e == effort) {
                return Ok(bad_argument(
                    format!(
                        "effort is default or one of {}, not {effort}",
                        known.join(", ")
                    ),
                    "pick an effort the effort list shows",
                ));
            }
        }
        let wanted = (effort != DEFAULT_EFFORT).then(|| effort.to_owned());
        if self.state.effort == wanted {
            return Ok(ok(pb::thread::SetEffortReply {}.encode_to_vec()));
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
            if let Err(answer) = self.send_live(input, cause, "effort").await {
                return Ok(answer);
            }
        }
        let ev = pb::thread::EffortChangedEvent {
            effort: wanted.unwrap_or_default(),
        };
        self.append(ctx, tk::EFFORT_CHANGED, ev.encode_to_vec())
            .await?;
        Ok(ok(pb::thread::SetEffortReply {}.encode_to_vec()))
    }

    /// `thread.swap_backend`: `swapped` is false when the thread is on
    /// that backend already (a model asked for is then `set_model`).
    pub(crate) async fn swap_backend(
        &mut self,
        ctx: &Ctx,
        cause: MsgId,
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
        if backend == created.backend {
            return match model {
                // A `SetModelReply` and `SwapBackendReply { swapped: false }`
                // encode alike (empty), so the answer is the swap's.
                Some(m) if self.state.model.as_deref() != Some(m.as_str()) => {
                    self.set_model(ctx, cause, &m).await
                }
                _ => Ok(ok(
                    pb::thread::SwapBackendReply { swapped: false }.encode_to_vec()
                )),
            };
        }
        if created.kind != ThreadKind::Thread || created.chain.len() != 1 {
            return Ok(bad_argument(
                "only a top-level thread can move to another backend",
                "start a new thread on that backend",
            ));
        }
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
        // What the session said since the last drain counts.
        self.drain(ctx).await?;
        self.sync_state().await?;
        // A subagent the log leaves open ended with its process.
        let subagents = self.hot.is_some()
            && self
                .state
                .children
                .values()
                .any(|c| c.mirrored && c.done.is_none());
        if self.state.turn_open || self.asked || subagents || !self.asks.is_empty() {
            return Ok(bad_argument(
                "the thread is working",
                "change the backend when its turn and its agents end",
            ));
        }
        if self.handoff_text(None).await?.is_none() {
            return Ok(bad_argument(
                "the thread this one was forked from cannot be read, so its conversation \
                 cannot move",
                "start a new thread on that backend",
            ));
        }
        let target = self.deps.host.manifest(&backend);
        let mode = self
            .state
            .mode
            .clone()
            .or(created.mode.clone())
            .filter(|m| CARRIED_MODES.contains(&m.as_str()))
            .filter(|m| {
                target
                    .as_ref()
                    .is_none_or(|t| t.modes.is_empty() || t.modes.iter().any(|s| s.id == *m))
            });
        if self.hot.is_some() {
            self.cool(ctx, "swap").await?;
            if let Some(why) = self.unsaved.take() {
                return Ok(bad_argument(
                    format!("the end of this conversation could not be saved: {why}"),
                    "try again to move the thread without it",
                ));
            }
        }
        self.warm = None;
        self.relaunch = false;
        let ev = pb::thread::BackendSwappedEvent {
            backend,
            from: created.backend,
            model,
            mode,
        };
        self.append(ctx, tk::BACKEND_SWAPPED, ev.encode_to_vec())
            .await?;
        // 0.5's notice: where the thread goes on, and that the next
        // message sends the conversation (or what was missed) to the new
        // backend's provider.
        let returning = self.state.handoff_since().is_some();
        let since = self.state.handoff_since();
        let handed = self.handoff_text(since).await?.flatten();
        let handed = handed.map(|h| h.left_out);
        let name = self.backend_name();
        self.tell(ctx, crate::handoff::notice(&name, returning, handed))
            .await?;
        Ok(ok(
            pb::thread::SwapBackendReply { swapped: true }.encode_to_vec()
        ))
    }
}
