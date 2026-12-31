//! The overflow summary (routes spec 8). When a full seed does not fit
//! its target and no stored summary's tail fits, the model the thread
//! moves away from writes a summary of the turns left out. The makers, in
//! order (8.3):
//!
//! 1. `outgoing_session`: one summary turn in the outgoing session, in
//!    its read-only mode, every tool call denied. A parked session is
//!    heated for it, resuming its native session.
//! 2. `outgoing_helper`: the outgoing backend's helper CLI, in chunks that
//!    fit its window, each rolled into the last. Only for a backend with
//!    a helper CLI.
//! 3. `cut`: H7's own text, no model.
//!
//! A reply that is empty, under 50 words or a refusal counts as failed.
//! Each result is logged once as `context_summary`. The plan runs when a
//! route applies (6.3 step 2), before the outgoing session cools, and
//! again at send time when a full seed still does not fit (7.2). At send
//! time the outgoing session has cooled and the target's runs, so the
//! chain starts at the helper.

use h7_backend_contract::{BackendEvent, EventBody, TurnStatus};
use h7_backend_runtime::helper::HelperAsk;
use h7_backend_runtime::{Input, SessionEvent};
use h7_kernel::{ActorFault, Ctx};
use h7_services_api::pb::thread as t;
use prost::Message;

use crate::actor::ThreadActor;
use crate::kinds::thread as tk;
use crate::route::Route;
use crate::seed::{self, summary};

/// A summary a model wrote, and which maker it was.
type Made = (String, t::SummaryMaker);

impl ThreadActor {
    /// Plans the full seed for a move from `from` to `to` against the
    /// whole history (routes spec 6.3 step 2) and makes the summary it
    /// needs, if any. The plan is against the full seed even when `to`
    /// may resume a session of its own: only the send learns whether that
    /// works.
    pub(crate) async fn plan_seed(
        &mut self,
        ctx: &Ctx,
        from: &Route,
        to: &Route,
    ) -> Result<(), ActorFault> {
        let Some(entries) = self.history().await? else {
            return Ok(());
        };
        let known = self.deps.follower.catalog().await;
        let manifest = self.deps.host.manifest(&to.backend);
        let target = known.target(&to.to_pb(), manifest.as_ref());
        let summaries = seed::summaries(&entries);
        if let seed::Plan::NeedsSummary { up_to } = seed::plan(&entries, &target, &summaries) {
            let input = Summarize {
                known: &known,
                from,
                target: &target,
                entries: &entries,
                up_to,
            };
            self.summarize(ctx, &input, true).await?;
        }
        Ok(())
    }

    /// Whether a move from the applied route to `to` needs a summary: the
    /// full seed does not fit and no stored summary's tail does.
    pub(crate) async fn needs_summary(&self, to: &Route) -> Result<bool, ActorFault> {
        let Some(entries) = self.history().await? else {
            return Ok(false);
        };
        let known = self.deps.follower.catalog().await;
        let manifest = self.deps.host.manifest(&to.backend);
        let target = known.target(&to.to_pb(), manifest.as_ref());
        let summaries = seed::summaries(&entries);
        let plan = seed::plan(&entries, &target, &summaries);
        Ok(matches!(plan, seed::Plan::NeedsSummary { .. }))
    }

    /// Makes a summary of every entry up to `input.up_to` for its target
    /// and logs it as `context_summary`. `turn`: the outgoing session is
    /// the applied one and may write it in a summary turn.
    pub(crate) async fn summarize(
        &mut self,
        ctx: &Ctx,
        input: &Summarize<'_>,
        turn: bool,
    ) -> Result<(), ActorFault> {
        // The latest summary it stands on: a new one rolls it in.
        let prior = seed::summaries(input.entries)
            .into_iter()
            .filter(|s| s.covers_to_seq < input.up_to)
            .max_by_key(|s| s.seq);
        let mut made = None;
        if turn {
            made = self.summary_turn(ctx, input).await?;
        }
        if made.is_none() {
            made = self.summary_helper(input, prior.as_ref()).await;
        }
        let ev = match made {
            Some((text, maker)) => t::ContextSummaryEvent {
                text,
                covers_to_seq: input.up_to,
                maker: maker as i32,
                made_by: Some(input.from.to_pb()),
                prior_seq: prior.map(|s| s.seq),
                for_route: Some(input.target.route.clone()),
            },
            // The cut rolls in the prior summary too (8.1).
            None => t::ContextSummaryEvent {
                text: seed::rolled_cut(input.entries, prior.as_ref(), input.up_to),
                covers_to_seq: input.up_to,
                maker: t::SummaryMaker::Cut as i32,
                made_by: None,
                prior_seq: prior.map(|s| s.seq),
                for_route: Some(input.target.route.clone()),
            },
        };
        self.append(ctx, tk::CONTEXT_SUMMARY, ev.encode_to_vec())
            .await
    }

    /// The summary turn (routes spec 8.2) in the applied session, heated
    /// with resume when it is parked. `None` when it cannot run or its
    /// reply does not count.
    async fn summary_turn(
        &mut self,
        ctx: &Ctx,
        input: &Summarize<'_>,
    ) -> Result<Option<Made>, ActorFault> {
        // A session still owed its seed lacks the history.
        if self.state.seed_due.is_some() || self.state.route() != Some(input.from) {
            return Ok(None);
        }
        // Read-only, switched live: else the helper.
        let Some(manifest) = self.deps.host.manifest(&input.from.backend) else {
            return Ok(None);
        };
        let has = |id: &str| manifest.modes.iter().any(|m| m.id == id);
        if !manifest.capabilities.mode_live || !has(summary::READ_ONLY_MODE) {
            return Ok(None);
        }
        let Some((n, first)) = seed::covered(input.entries, input.up_to) else {
            return Ok(None);
        };
        if self.hot.is_none() {
            // A session that never ran has nothing to summarize.
            if self.state.session_id().is_none() || self.heat(ctx, true).await.is_err() {
                return Ok(None);
            }
            if !self.went_on || self.opened().await == Some(false) {
                return Ok(None);
            }
        }
        let before = self.state.mode.clone().or_else(|| {
            let created = self.state.created.as_ref()?;
            created.mode.clone()
        });
        let switch = before.as_deref() != Some(summary::READ_ONLY_MODE);
        if switch && !self.send_mode(summary::READ_ONLY_MODE).await {
            return Ok(None);
        }
        let words = summary::words(input.target.budget());
        let label = input.known.label(&input.target.route);
        let prompt = summary::prompt(&label, n, &first, words);
        self.summarizing = true;
        let sent = match &self.hot {
            Some(hot) => hot.send_summary(prompt).await.is_ok(),
            None => false,
        };
        let text = if sent {
            self.read_summary_turn(ctx).await
        } else {
            Ok(None)
        };
        self.summarizing = false;
        let text = text?;
        if switch {
            let back = before.unwrap_or_else(|| summary::DEFAULT_MODE.to_owned());
            if has(back.as_str()) {
                self.send_mode(&back).await;
            }
        }
        self.sync_state().await?;
        Ok(text
            .filter(|text| summary::usable(text))
            .map(|text| (text, t::SummaryMaker::OutgoingSession)))
    }

    /// Switches the running session's mode; `false` when it refused.
    async fn send_mode(&self, mode: &str) -> bool {
        let Some(hot) = &self.hot else {
            return false;
        };
        let input = Input::SetMode {
            mode: mode.to_owned(),
        };
        hot.send(input, None).await.is_ok()
    }

    /// Reads the tap until the summary turn ends: the main agent's text,
    /// when the turn completed. Every event goes through the thread as a
    /// drain's would, so tool calls meet the gate and usage is counted.
    /// A turn that runs past `summary_wait` is interrupted, and one whose
    /// session ends gives nothing.
    async fn read_summary_turn(&mut self, ctx: &Ctx) -> Result<Option<String>, ActorFault> {
        let deadline = tokio::time::Instant::now() + self.deps.summary_wait;
        let mut texts: Vec<String> = Vec::new();
        loop {
            let ev = match self.early.pop_front() {
                Some(ev) => ev,
                None => {
                    let Some(rx) = self.tap.as_mut() else {
                        return Ok(None);
                    };
                    match tokio::time::timeout_at(deadline, rx.recv()).await {
                        Ok(Some(ev)) => ev,
                        Ok(None) => return Ok(None),
                        Err(_) => {
                            if let Some(hot) = &self.hot {
                                let _ = hot.send(Input::Interrupt, None).await;
                            }
                            return Ok(None);
                        }
                    }
                }
            };
            let (agent, body) = match ev {
                SessionEvent::Backend(BackendEvent { agent, body }) => (agent, body),
                exited @ SessionEvent::Exited { .. } => {
                    // The next drain or cool tells it.
                    self.early.push_front(exited);
                    return Ok(None);
                }
            };
            let main = agent.is_none();
            let mut ended = None;
            match &body {
                EventBody::Text { text } if main => texts.push(text.clone()),
                EventBody::TurnEnded { status, .. } if main => ended = Some(*status),
                _ => {}
            }
            self.on_event(ctx, agent.map(|a| a.0), body).await?;
            if let Some(status) = ended {
                // Not the person's turn: nothing reports it.
                self.turn_done = None;
                let done = status == TurnStatus::Completed;
                return Ok(done.then(|| texts.join("\n\n")));
            }
        }
    }

    /// The summary by the outgoing backend's helper CLI (routes spec 8.3,
    /// `outgoing_helper`): the turns it stands for, after the prior
    /// summary, in chunks that fit the outgoing window, each rolled into
    /// the summary so far. `None` when the backend has no helper CLI or a
    /// reply does not count.
    async fn summary_helper(
        &self,
        input: &Summarize<'_>,
        prior: Option<&seed::Summary>,
    ) -> Option<Made> {
        let from = input.from;
        // It runs on the backend's main login: only text of that one may go
        // there. A thread on an added account takes H7's own cut.
        if from.account.is_some() || !self.deps.helpers.has(&from.backend) {
            return None;
        }
        let known = input.known;
        let manifest = self.deps.host.manifest(&from.backend);
        let outgoing = known.target(&from.to_pb(), manifest.as_ref());
        let budget = input.target.budget();
        let cap = seed::budget::summary_cap(budget);
        let words = summary::words(budget);
        let label = |r: &seed::Route| known.label(r);
        let after = prior.map(|s| s.covers_to_seq);
        let blocks = seed::old_part(input.entries, after, input.up_to, &label);
        if blocks.is_empty() {
            return None;
        }
        // Each call holds its chunk, the summary so far and the answer.
        let room = outgoing.budget().saturating_sub(cap.saturating_mul(2));
        let to = known.label(&input.target.route);
        // The outgoing model: the route's, else the one its session ran,
        // else the backend's default.
        let native = self.state.native.get(&from.key());
        let model = (from.model.clone())
            .or_else(|| native.and_then(|n| n.model.clone()))
            .or_else(|| {
                let m = manifest.as_ref()?;
                m.models.iter().find(|x| x.default).map(|x| x.id.clone())
            })
            .unwrap_or_default();
        let mut rolled = prior.map(|s| s.text.clone());
        for chunk in summary::chunks(&blocks, room) {
            let ask = HelperAsk {
                model: model.clone(),
                prompt: summary::helper_prompt(&to, rolled.as_deref(), &chunk, words),
                system: None,
                max_tokens: u32::try_from(cap).unwrap_or(u32::MAX),
            };
            match self.deps.helpers.ask(&from.backend, &ask).await {
                Ok(answer) if summary::usable(&answer.text) => rolled = Some(answer.text),
                _ => return None,
            }
        }
        rolled.map(|text| (text, t::SummaryMaker::OutgoingHelper))
    }
}

/// What a summary is made from.
pub(crate) struct Summarize<'a> {
    pub known: &'a seed::Catalog,
    /// The route the thread moves away from: its model writes it.
    pub from: &'a Route,
    /// The seed it is for.
    pub target: &'a seed::Target,
    /// The thread's log, from its start.
    pub entries: &'a [seed::Entry],
    /// It stands for every entry up to here.
    pub up_to: u64,
}
