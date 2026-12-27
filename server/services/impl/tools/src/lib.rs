//! The tools service: tools that plugins give agents.
//!
//! - **State.** Registrations are the log at the service's address
//!   (`tools.tool_registered`, `tools.tool_unregistered`), folded on each
//!   read. Nothing is held in memory but a write lock, so a new service on
//!   the same store sees the same tools.
//! - **Owners.** A tool's owner is the caller that registered it. Only the
//!   owner updates or unregisters it; registering a name another owner holds
//!   is `h7/tools_taken`. Registering the same tool again changes nothing.
//! - **Checks.** Names are `^[a-z0-9_-]{1,64}$`. The input schema is a JSON
//!   Schema object of at most [`MAX_SCHEMA`] bytes, checked at every depth
//!   (see `schema.rs`), and stored in a canonical form (no spaces, keys
//!   sorted), so the text agents get is the text that was checked and two
//!   spellings of one schema are one tool. A description has at most
//!   [`MAX_DESCRIPTION`] bytes. An owner has at most [`MAX_TOOLS`] tools.
//! - **Running.** `invoke` runs a tool in its owner through the
//!   [`ToolRunner`] port (Plan 10) and cuts its output to [`MAX_OUTPUT`].
//!   A runner's error reaches the agent as its first line, at most
//!   [`MAX_WHY`] characters.

use std::collections::BTreeMap;
use std::sync::Arc;

use h7_kernel::Address;
use h7_services_api::errors::ToolsError;
use h7_services_api::pb::tools as t;
use h7_services_api::rt;
use h7_services_api::tools::{self, ToolsService};
use h7_services_host::own_log::{append_event, folded};
use h7_services_host::{CallCtx, Hosted, bad_argument};
use h7_store::frame::StoredEntry;
use h7_store::store::Store;
use prost::Message;

mod schema;

/// The log entry kind of a registration.
pub const REGISTERED: &str = "tools.tool_registered";
/// The log entry kind of a removal.
pub const UNREGISTERED: &str = "tools.tool_unregistered";
/// Characters in a tool name.
pub const MAX_NAME: usize = 64;
/// Bytes in a tool's input schema, as given.
pub const MAX_SCHEMA: usize = 16 * 1024;
/// Bytes in a tool's description.
pub const MAX_DESCRIPTION: usize = 4 * 1024;
/// Tools one owner may have.
pub const MAX_TOOLS: usize = 32;
/// Bytes of output an `invoke` returns, the cut note included.
pub const MAX_OUTPUT: usize = 256 * 1024;
/// Characters of a runner's error message that reach the agent.
pub const MAX_WHY: usize = 300;

/// Where the folded registrations are kept in the store's index.
const FOLDED: &str = "tools/registered";

/// Runs a tool in the actor that owns it (Plan 10 implements this).
pub trait ToolRunner: Send + Sync + 'static {
    /// Runs `tool` in its owner; returns (output, is_error).
    ///
    /// Only `by` is authenticated: it is the caller the kernel delivered
    /// the call from. `thread` is what the caller claimed and is not
    /// checked here, so a runner must not grant anything on its strength
    /// (Plan 10 checks it against `by`, or treats it as a hint).
    fn invoke<'a>(
        &'a self,
        tool: &'a t::ToolInfo,
        input_json: &'a str,
        thread: Option<&'a Address>,
        by: &'a Address,
    ) -> rt::BoxFuture<'a, Result<(String, bool), rt::ServiceError>>;
}

/// The registered tools in `entries`, by name.
pub fn fold(entries: &[StoredEntry]) -> BTreeMap<String, t::ToolInfo> {
    let mut state = t::ListReply::default();
    for e in entries {
        apply(&mut state, e);
    }
    by_name(state)
}

fn by_name(state: t::ListReply) -> BTreeMap<String, t::ToolInfo> {
    state
        .tools
        .into_iter()
        .map(|tool| (tool.name.clone(), tool))
        .collect()
}

/// Folds one log entry into the registered tools: one tool per name, the
/// first owner of a name keeps it, and only the owner removes it.
/// Entries that do not decode, and other kinds, are skipped.
pub fn apply(state: &mut t::ListReply, e: &StoredEntry) {
    match e.entry.kind.as_str() {
        REGISTERED => {
            let Some(tool) = t::ToolRegisteredEvent::decode(e.entry.payload.as_ref())
                .ok()
                .and_then(|ev| ev.tool)
            else {
                return;
            };
            match state.tools.iter_mut().find(|x| x.name == tool.name) {
                Some(held) if held.owner == tool.owner => *held = tool,
                Some(_) => {}
                None => state.tools.push(tool),
            }
        }
        UNREGISTERED => {
            if let Ok(ev) = t::ToolUnregisteredEvent::decode(e.entry.payload.as_ref()) {
                state
                    .tools
                    .retain(|x| !(x.name == ev.name && x.owner == ev.owner));
            }
        }
        _ => {}
    }
}

/// The tools service (key `tools`).
pub struct Tools {
    store: Arc<Store>,
    runner: Arc<dyn ToolRunner>,
    /// Held across read, check and append in `register` and `unregister`,
    /// so two callers never both see a name free. Bookkeeping, not state.
    write: tokio::sync::Mutex<()>,
}

impl Tools {
    pub fn new(store: Arc<Store>, runner: Arc<dyn ToolRunner>) -> Tools {
        Tools {
            store,
            runner,
            write: tokio::sync::Mutex::new(()),
        }
    }

    async fn all(&self, ctx: &CallCtx) -> Result<BTreeMap<String, t::ToolInfo>, ToolsError> {
        let state = folded(&self.store, ctx.service(), FOLDED, apply)
            .await
            .map_err(ToolsError::Other)?;
        Ok(by_name(state))
    }
}

fn bad(why: impl Into<String>) -> ToolsError {
    ToolsError::ToolsBadTool { why: why.into() }
}

/// Why `name` cannot name a tool, if it cannot.
fn name_problem(name: &str) -> Option<String> {
    if name.is_empty() {
        return Some("a tool needs a name".to_owned());
    }
    if name.len() > MAX_NAME {
        return Some(format!(
            "the name has {} characters; a tool name has at most {MAX_NAME}",
            name.len()
        ));
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        return Some(format!("{name:?}: use a-z, 0-9, _ and -"));
    }
    None
}

/// `text`, cut to [`MAX_OUTPUT`] bytes with a note saying so.
fn cut(text: String) -> String {
    if text.len() <= MAX_OUTPUT {
        return text;
    }
    let note = format!(
        "\n[cut by H7: the output was {} bytes; a tool returns at most {} KiB]",
        text.len(),
        MAX_OUTPUT / 1024
    );
    let mut end = MAX_OUTPUT - note.len();
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = text;
    out.truncate(end);
    out.push_str(&note);
    out
}

/// The first line of `message`, at most [`MAX_WHY`] characters: a
/// runner's error can be a whole trace, and it goes into an agent's context.
fn first_line(message: &str) -> String {
    let line = message.lines().next().unwrap_or_default().trim_end();
    let mut chars = line.chars();
    let mut out: String = chars.by_ref().take(MAX_WHY).collect();
    if chars.next().is_some() {
        out.push_str("...");
    }
    out
}

impl ToolsService<CallCtx> for Tools {
    fn list<'a>(
        &'a self,
        ctx: &'a CallCtx,
        _req: t::ListRequest,
    ) -> rt::BoxFuture<'a, Result<t::ListReply, ToolsError>> {
        Box::pin(async move {
            Ok(t::ListReply {
                tools: self.all(ctx).await?.into_values().collect(),
            })
        })
    }

    fn register<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: t::RegisterRequest,
    ) -> rt::BoxFuture<'a, Result<t::RegisterReply, ToolsError>> {
        Box::pin(async move {
            if let Some(why) = name_problem(&req.name) {
                return Err(bad(why));
            }
            if req.description.len() > MAX_DESCRIPTION {
                return Err(bad(format!(
                    "the description has {} bytes; a tool's description has at most {MAX_DESCRIPTION}",
                    req.description.len()
                )));
            }
            let input_schema_json = schema::check(&req.input_schema_json).map_err(|r| bad(r.0))?;
            let owner = ctx.caller().to_string();
            let tool = t::ToolInfo {
                name: req.name,
                description: req.description,
                input_schema_json,
                owner,
            };
            let _write = self.write.lock().await;
            let all = self.all(ctx).await?;
            match all.get(&tool.name) {
                Some(held) if held.owner != tool.owner => {
                    return Err(ToolsError::ToolsTaken {
                        name: tool.name,
                        owner: held.owner.clone(),
                    });
                }
                Some(held) if *held == tool => {
                    return Ok(t::RegisterReply { registered: false });
                }
                Some(_) => {}
                None => {
                    let owned = all.values().filter(|x| x.owner == tool.owner).count();
                    if owned >= MAX_TOOLS {
                        return Err(bad(format!(
                            "{} already has {owned} tools; an owner may have {MAX_TOOLS}",
                            tool.owner
                        )));
                    }
                }
            }
            let event = t::ToolRegisteredEvent { tool: Some(tool) };
            append_event(
                &self.store,
                ctx.service(),
                ctx.caller(),
                REGISTERED,
                &event,
                Some(ctx.msg_id()),
                ctx.taint().bits(),
            )
            .await
            .map_err(ToolsError::Other)?;
            Ok(t::RegisterReply { registered: true })
        })
    }

    fn unregister<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: t::UnregisterRequest,
    ) -> rt::BoxFuture<'a, Result<t::UnregisterReply, ToolsError>> {
        Box::pin(async move {
            let owner = ctx.caller().to_string();
            let _write = self.write.lock().await;
            let owned = self
                .all(ctx)
                .await?
                .get(&req.name)
                .is_some_and(|tool| tool.owner == owner);
            if !owned {
                return Ok(t::UnregisterReply { removed: false });
            }
            let event = t::ToolUnregisteredEvent {
                name: req.name,
                owner,
            };
            append_event(
                &self.store,
                ctx.service(),
                ctx.caller(),
                UNREGISTERED,
                &event,
                Some(ctx.msg_id()),
                ctx.taint().bits(),
            )
            .await
            .map_err(ToolsError::Other)?;
            Ok(t::UnregisterReply { removed: true })
        })
    }

    fn invoke<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: t::InvokeRequest,
    ) -> rt::BoxFuture<'a, Result<t::InvokeReply, ToolsError>> {
        Box::pin(async move {
            let mut all = self.all(ctx).await?;
            let Some(tool) = all.remove(&req.name) else {
                return Err(ToolsError::ToolsUnknown { name: req.name });
            };
            let thread = req
                .thread
                .as_deref()
                .map(str::parse::<Address>)
                .transpose()
                .map_err(|e| ToolsError::Other(bad_argument(format!("thread: {e}"))))?;
            // No lock is held while the tool runs.
            let (output, is_error) = self
                .runner
                .invoke(&tool, &req.input_json, thread.as_ref(), ctx.caller())
                .await
                .map_err(|e| ToolsError::ToolsFailed {
                    name: req.name,
                    why: first_line(&e.message),
                })?;
            Ok(t::InvokeReply {
                output: cut(output),
                is_error,
            })
        })
    }
}

impl Hosted for Tools {
    fn key(&self) -> &'static str {
        "tools"
    }

    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        method: &str,
        args: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        tools::dispatch(self, ctx, method, args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_lowercase_and_short() {
        for ok in ["a", "search_notes", "x-1", &"a".repeat(MAX_NAME)] {
            assert_eq!(name_problem(ok), None, "{ok}");
        }
        let long = "a".repeat(MAX_NAME + 1);
        for bad in ["", "Bad", "has space", "dot.ted", "caf\u{e9}", &long] {
            assert!(name_problem(bad).is_some(), "{bad:?}");
        }
    }

    #[test]
    fn a_runner_error_keeps_its_first_line_cut_short() {
        assert_eq!(first_line("boom\n  at frame 1\n  at frame 2"), "boom");
        assert_eq!(first_line(""), "");
        let exact = "\u{e9}".repeat(MAX_WHY);
        assert_eq!(first_line(&exact), exact);
        let long = first_line(&"\u{e9}".repeat(MAX_WHY + 1));
        assert_eq!(long.chars().count(), MAX_WHY + 3);
        assert!(long.ends_with("\u{e9}..."));
    }

    #[test]
    fn long_output_is_cut_on_a_char_boundary_with_a_note() {
        assert_eq!(cut("short".into()), "short");
        let exact = "a".repeat(MAX_OUTPUT);
        assert_eq!(cut(exact.clone()), exact);
        let long = "\u{e9}".repeat(MAX_OUTPUT);
        let out = cut(long);
        assert!(out.len() <= MAX_OUTPUT);
        assert!(
            out.ends_with("a tool returns at most 256 KiB]"),
            "{}",
            &out[out.len() - 80..]
        );
        assert!(out.contains(&format!("the output was {} bytes", 2 * MAX_OUTPUT)));
    }
}
