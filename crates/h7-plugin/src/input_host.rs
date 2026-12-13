//! The plugins' input-box hooks for the server (`h7_server::input::InputHooks`): mention providers,
//! the pre-send chain and rich completion. Each call is a job on its plugin's own thread
//! (`submit_ext`) under its own budget; the server never waits longer than that.
//!
//! Faults: the pre-send chain runs on every message, so a raise, a bad return or an overrun counts
//! a fault there (and keeps the text). Mentions and completion run because the user asked; their
//! failures are logged and give nothing, like M5 completion.

use std::rc::Rc;
use std::sync::{Arc, Weak};
use std::time::Instant;

use futures_util::FutureExt;
use futures_util::future::join_all;
use h7_protocol::input::{CompletionItem, MentionInfo, MentionItem, MentionRef};
use h7_server::input::{InputHooks, SubmitOutcome};
use mlua::Value;

use crate::api::ctx::tool_ctx;
use crate::api::input::{cut, items_from_lua};
use crate::error::HandlerError;
use crate::instance::{ExtRun, Fault, PluginHandle, Shared};
use crate::limits::{
    EXPAND_BUDGET, MAX_EVENT_BYTES, MAX_MENTION_ITEMS, MENTION_BUDGET, SUBMIT_BUDGET,
    SUBMIT_CHAIN_BUDGET,
};
use crate::manager::PluginManager;

/// Accepted mentions of one message that are expanded; the rest are ignored.
const MAX_MENTION_REFS: usize = 8;
/// A refusal's reason, in characters.
const REASON_CHARS: usize = 200;

pub(crate) struct ManagerHooks(pub(crate) Weak<PluginManager>);

enum Verdict {
    Keep,
    Rewrite(String),
    Refuse(String),
}

fn handler_text(error: HandlerError) -> String {
    match error {
        HandlerError::Raised { message, .. } => message,
        HandlerError::Budget => "over its time budget".to_owned(),
        HandlerError::Memory => "out of memory".to_owned(),
        HandlerError::Poisoned => Fault::Stopped.to_string(),
    }
}

fn ctx_for(shared: &Shared, session: Option<&str>) -> mlua::Result<mlua::Table> {
    tool_ctx(
        &shared.lua,
        &shared.wrap,
        &shared.memory_for,
        &shared.name,
        session,
        shared.link.clone(),
    )
}

impl ManagerHooks {
    /// The running plugins in chain order.
    fn plugins(&self) -> Vec<Arc<PluginHandle>> {
        self.0
            .upgrade()
            .map(|manager| manager.chain().plugins.clone())
            .unwrap_or_default()
    }

    /// Each provider name with its description and the plugin holding it: the first in chain order.
    fn providers(&self) -> Vec<(String, String, Arc<PluginHandle>)> {
        let mut held: Vec<(String, String, Arc<PluginHandle>)> = Vec::new();
        for handle in self.plugins() {
            for (name, description) in &handle.loaded().mentions {
                if let Some((_, _, first)) = held.iter().find(|(n, _, _)| n == name) {
                    tracing::debug!(
                        plugin = handle.name(),
                        provider = %name,
                        holder = first.name(),
                        "mention provider name already held"
                    );
                    continue;
                }
                held.push((name.clone(), description.clone(), Arc::clone(&handle)));
            }
        }
        held
    }
}

async fn ask_provider(
    handle: Arc<PluginHandle>,
    provider: String,
    session: String,
    query: String,
) -> Vec<MentionItem> {
    let deadline = Instant::now() + MENTION_BUDGET;
    let name = provider.clone();
    let answer = handle
        .submit_ext(deadline, move |reply| -> ExtRun {
            Box::new(move |shared: Rc<Shared>| {
                async move {
                    let items = mention_items(&shared, &name, &session, &query, deadline).await;
                    let _ = reply.send(items);
                }
                .boxed_local()
            })
        })
        .await;
    match answer {
        Ok(Ok(items)) => items
            .into_iter()
            .map(|item| MentionItem {
                provider: provider.clone(),
                value: item.value,
                label: item.label,
                detail: item.detail,
            })
            .collect(),
        Ok(Err(why)) => {
            tracing::warn!(
                plugin = handle.name(),
                provider,
                why,
                "mention provider failed"
            );
            Vec::new()
        }
        Err(fault) => {
            tracing::warn!(plugin = handle.name(), provider, %fault, "mention provider failed");
            Vec::new()
        }
    }
}

async fn mention_items(
    shared: &Shared,
    provider: &str,
    session: &str,
    query: &str,
    deadline: Instant,
) -> Result<Vec<CompletionItem>, String> {
    if Instant::now() >= deadline {
        return Err("over its time budget".to_owned());
    }
    let complete = shared
        .registry
        .borrow()
        .mentions
        .iter()
        .find(|m| m.name == provider)
        .map(|m| m.complete.clone())
        .ok_or_else(|| "the provider is gone".to_owned())?;
    let ctx = ctx_for(shared, Some(session)).map_err(|e| e.to_string())?;
    let query = shared.lua.create_string(query).map_err(|e| e.to_string())?;
    let mut out = shared
        .call(&complete, (query, ctx), deadline)
        .await
        .map_err(handler_text)?;
    items_from_lua(out.pop_front().unwrap_or(Value::Nil))
}

async fn submit_call(
    shared: &Shared,
    session: Option<&str>,
    text: &str,
    deadline: Instant,
) -> Result<Verdict, Fault> {
    if Instant::now() >= deadline {
        return Err(Fault::Timeout);
    }
    let handler = shared
        .registry
        .borrow()
        .on_submit
        .clone()
        .ok_or(Fault::Stopped)?;
    let ctx = ctx_for(shared, session).map_err(|e| Fault::Invalid(e.to_string()))?;
    let given = shared
        .lua
        .create_string(text)
        .map_err(|e| Fault::Invalid(e.to_string()))?;
    let mut out = shared
        .call(&handler, (given, ctx), deadline)
        .await
        .map_err(Fault::from)?;
    match out.pop_front().unwrap_or(Value::Nil) {
        Value::Nil | Value::Boolean(true) => Ok(Verdict::Keep),
        Value::String(new) => {
            let new = new
                .to_str()
                .map(|s| s.to_string())
                .map_err(|_| Fault::Invalid("on_submit returned text that is not UTF-8".into()))?;
            if new.trim().is_empty() {
                return Err(Fault::Invalid(
                    "on_submit returned an empty message; return false, reason to refuse".into(),
                ));
            }
            if new.len() > MAX_EVENT_BYTES {
                return Err(Fault::Invalid(format!(
                    "on_submit returned more than {MAX_EVENT_BYTES} bytes"
                )));
            }
            Ok(Verdict::Rewrite(new))
        }
        Value::Boolean(false) => {
            let reason = match out.pop_front() {
                Some(Value::String(reason)) => reason
                    .to_str()
                    .map(|r| cut(&r, REASON_CHARS))
                    .unwrap_or_default(),
                _ => String::new(),
            };
            Ok(Verdict::Refuse(if reason.trim().is_empty() {
                "no reason given".into()
            } else {
                reason
            }))
        }
        other => Err(Fault::Invalid(format!(
            "on_submit must return nil, a string, or false and a reason; it returned a {}",
            other.type_name()
        ))),
    }
}

async fn expand_call(
    shared: &Shared,
    mention: &MentionRef,
    session: &str,
    deadline: Instant,
) -> Result<Option<String>, String> {
    if Instant::now() >= deadline {
        return Err("over its time budget".to_owned());
    }
    let expand = shared
        .registry
        .borrow()
        .mentions
        .iter()
        .find(|m| m.name == mention.provider)
        .and_then(|m| m.expand.clone());
    let Some(expand) = expand else {
        return Ok(None);
    };
    let ctx = ctx_for(shared, Some(session)).map_err(|e| e.to_string())?;
    let value = shared
        .lua
        .create_string(&mention.value)
        .map_err(|e| e.to_string())?;
    let mut out = shared
        .call(&expand, (value, ctx), deadline)
        .await
        .map_err(handler_text)?;
    match out.pop_front().unwrap_or(Value::Nil) {
        Value::Nil => Ok(None),
        Value::String(text) => {
            Ok(Some(text.to_str().map(|s| s.to_string()).map_err(
                |_| "expand returned text that is not UTF-8".to_owned(),
            )?))
        }
        other => Err(format!(
            "expand must return a string or nil; it returned a {}",
            other.type_name()
        )),
    }
}

/// Runs one plugin's `on_submit` on its thread.
async fn submit_one(
    handle: &PluginHandle,
    session: Option<&str>,
    text: &str,
    deadline: Instant,
) -> Result<Verdict, Fault> {
    let (session, given) = (session.map(str::to_owned), text.to_owned());
    let answer = handle
        .submit_ext(deadline, move |reply| -> ExtRun {
            Box::new(move |shared: Rc<Shared>| {
                async move {
                    let verdict = submit_call(&shared, session.as_deref(), &given, deadline).await;
                    let _ = reply.send(verdict);
                }
                .boxed_local()
            })
        })
        .await;
    answer.and_then(|verdict| verdict)
}

async fn expand_one(
    handle: Arc<PluginHandle>,
    mention: MentionRef,
    session: String,
    deadline: Instant,
) -> Option<(String, String)> {
    let m = mention.clone();
    let answer = handle
        .submit_ext(deadline, move |reply| -> ExtRun {
            Box::new(move |shared: Rc<Shared>| {
                async move {
                    let _ = reply.send(expand_call(&shared, &m, &session, deadline).await);
                }
                .boxed_local()
            })
        })
        .await;
    match answer {
        Ok(Ok(Some(text))) if !text.trim().is_empty() => Some((handle.name().to_owned(), text)),
        Ok(Ok(_)) => None,
        Ok(Err(why)) => {
            tracing::warn!(
                plugin = handle.name(),
                provider = %mention.provider,
                why,
                "mention expand failed"
            );
            None
        }
        Err(fault) => {
            tracing::warn!(
                plugin = handle.name(),
                provider = %mention.provider,
                %fault,
                "mention expand failed"
            );
            None
        }
    }
}

#[async_trait::async_trait]
impl InputHooks for ManagerHooks {
    fn mentions(&self) -> Vec<MentionInfo> {
        self.providers()
            .into_iter()
            .map(|(name, description, handle)| MentionInfo {
                name,
                description,
                plugin: handle.name().to_owned(),
            })
            .collect()
    }

    async fn mention_complete(&self, session_id: &str, query: &str) -> Vec<MentionItem> {
        let asks = self.providers().into_iter().map(|(name, _, handle)| {
            ask_provider(handle, name, session_id.to_owned(), query.to_owned())
        });
        let mut items: Vec<MentionItem> = join_all(asks).await.into_iter().flatten().collect();
        items.truncate(MAX_MENTION_ITEMS);
        items
    }

    async fn complete_items(
        &self,
        session_id: &str,
        command: &str,
        arg: &str,
        prefix: &str,
    ) -> Vec<CompletionItem> {
        let Some(manager) = self.0.upgrade() else {
            return Vec::new();
        };
        let chain = manager.chain();
        match chain.commands.iter().find(|(c, _)| c.name == command) {
            Some((_, handle)) => {
                handle
                    .complete_items(session_id, command, arg, prefix)
                    .await
            }
            None => Vec::new(),
        }
    }

    async fn on_submit(&self, session_id: Option<&str>, text: String) -> SubmitOutcome {
        let chain_deadline = Instant::now() + SUBMIT_CHAIN_BUDGET;
        let mut text = text;
        let mut by: Vec<String> = Vec::new();
        for handle in self.plugins().into_iter().filter(|p| p.loaded().on_submit) {
            let now = Instant::now();
            if now >= chain_deadline {
                tracing::warn!(
                    plugin = handle.name(),
                    "the pre-send chain ran out of time; this hook was skipped"
                );
                break;
            }
            let deadline = (now + SUBMIT_BUDGET).min(chain_deadline);
            match submit_one(&handle, session_id, &text, deadline).await {
                Ok(Verdict::Keep) => {}
                Ok(Verdict::Rewrite(new)) => {
                    if new != text {
                        text = new;
                        by.push(handle.name().to_owned());
                    }
                }
                Ok(Verdict::Refuse(reason)) => {
                    return SubmitOutcome::Refused {
                        plugin: handle.name().to_owned(),
                        reason,
                    };
                }
                // A fault keeps the text as it was before this hook.
                Err(Fault::Stopped) => {}
                Err(fault) => handle.note_fault(&fault),
            }
        }
        if by.is_empty() {
            SubmitOutcome::Keep(text)
        } else {
            SubmitOutcome::Rewritten { text, by }
        }
    }

    async fn expand(&self, session_id: &str, mentions: &[MentionRef]) -> Vec<(String, String)> {
        let providers = self.providers();
        let deadline = Instant::now() + EXPAND_BUDGET;
        let calls = mentions
            .iter()
            .take(MAX_MENTION_REFS)
            .filter_map(|mention| {
                let (_, _, handle) = providers
                    .iter()
                    .find(|(name, _, _)| *name == mention.provider)?;
                Some(expand_one(
                    Arc::clone(handle),
                    mention.clone(),
                    session_id.to_owned(),
                    deadline,
                ))
            });
        join_all(calls).await.into_iter().flatten().collect()
    }
}
