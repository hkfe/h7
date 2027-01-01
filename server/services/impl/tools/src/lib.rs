//! The tools service: tools that plugins give agents.
//!
//! - **State.** Registrations are the log at the service's address
//!   (`tools.tool_registered`, `tools.tool_unregistered`), folded on each
//!   read. Nothing is held in memory but a write lock, so a new service on
//!   the same store sees the same tools.
//! - **Owners.** A tool's owner is the caller that registered it. Only the
//!   owner updates or unregisters it; registering a name another owner holds
//!   is `h7/tools_taken`. Registering the same tool again changes nothing.
//! - **Plugin tools.** The plugin host lists each plugin's `[tools]`
//!   through [`Tools::sync_plugins`], as `<plugin>.<tool>` owned by
//!   `plugin/<plugin>` (plugin API v3 14.1). Only that path makes a name
//!   with a dot, so an H7 tool name always says which plugin runs it.
//! - **Checks.** Names are `^[a-z0-9_-]{1,64}$`, or `<plugin>.<tool>` from
//!   the plugin host. The input schema is a JSON
//!   Schema object of at most [`MAX_SCHEMA`] bytes, checked at every depth
//!   (see `schema.rs`), and stored in a canonical form (no spaces, keys
//!   sorted), so the text agents get is the text that was checked and two
//!   spellings of one schema are one tool. A description has at most
//!   [`MAX_DESCRIPTION`] bytes. An owner has at most [`MAX_TOOLS`] tools.
//! - **Running.** `invoke` runs a tool in its owner through the
//!   [`ToolRunner`] port (Plan 10) and cuts its output to [`MAX_OUTPUT`].
//!   A runner's error reaches the agent as its first line, at most
//!   [`MAX_WHY`] characters.
//! - **Errors for models.** [`model_text`] words a coded error for a
//!   model by its class: what failed, and whether to retry or tell the
//!   person. A model never sees the `next` step written for people.

use std::collections::BTreeMap;
use std::sync::Arc;

use h7_errors::{Class, ErrorSpec, H7Error, Retry, Show};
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
/// Bytes in a tool's `confirm` text.
pub const MAX_CONFIRM: usize = 200;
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
        self.all_at(ctx.service()).await
    }

    async fn all_at(&self, service: &Address) -> Result<BTreeMap<String, t::ToolInfo>, ToolsError> {
        let state = folded(&self.store, service, FOLDED, apply)
            .await
            .map_err(ToolsError::Other)?;
        Ok(by_name(state))
    }

    /// Makes the plugins' tools in the log at `service` (`svc/tools`) the
    /// ones `offered`: each named `<plugin>.<tool>` and owned by
    /// `plugin/<plugin>`, as the plugin host lists them. A plugin tool no
    /// longer offered is removed; a new or changed one is registered. Tools
    /// without a dot in their name are left alone. Returns the offered
    /// tools that were refused, each with why; the others still go in.
    pub async fn sync_plugins(
        &self,
        service: &Address,
        offered: Vec<t::ToolInfo>,
    ) -> Result<Vec<(String, ToolsError)>, ToolsError> {
        let mut refused = Vec::new();
        let mut keep: BTreeMap<String, t::ToolInfo> = BTreeMap::new();
        for tool in offered {
            match plugin_tool(tool) {
                Ok(tool) => {
                    keep.insert(tool.name.clone(), tool);
                }
                Err((name, e)) => refused.push((name, e)),
            }
        }
        let _write = self.write.lock().await;
        let all = self.all_at(service).await?;
        for held in all.values().filter(|x| x.name.contains('.')) {
            if keep.get(&held.name).is_some_and(|k| k.owner == held.owner) {
                continue;
            }
            let Ok(owner) = held.owner.parse::<Address>() else {
                continue;
            };
            let event = t::ToolUnregisteredEvent {
                name: held.name.clone(),
                owner: held.owner.clone(),
            };
            append_event(&self.store, service, &owner, UNREGISTERED, &event, None, 0)
                .await
                .map_err(ToolsError::Other)?;
        }
        let mut owned: BTreeMap<String, usize> = BTreeMap::new();
        for tool in keep.into_values() {
            let count = owned.entry(tool.owner.clone()).or_default();
            *count += 1;
            if *count > MAX_TOOLS {
                refused.push((
                    tool.name.clone(),
                    bad(format!("{} offers more than {MAX_TOOLS} tools", tool.owner)),
                ));
                continue;
            }
            // A tool held by another owner was removed above.
            if all.get(&tool.name) == Some(&tool) {
                continue;
            }
            let Ok(owner) = tool.owner.parse::<Address>() else {
                continue;
            };
            let event = t::ToolRegisteredEvent { tool: Some(tool) };
            append_event(&self.store, service, &owner, REGISTERED, &event, None, 0)
                .await
                .map_err(ToolsError::Other)?;
        }
        Ok(refused)
    }
}

/// `tool` checked as a plugin's tool: named `<plugin>.<tool>`, owned by
/// `plugin/<plugin>`, with a valid description and schema (the schema in
/// its canonical form). Refused, the tool's name and why.
#[allow(
    clippy::result_large_err,
    reason = "a refusal is listed with its tool, once per listing"
)]
fn plugin_tool(mut tool: t::ToolInfo) -> Result<t::ToolInfo, (String, ToolsError)> {
    let name = tool.name.clone();
    let fail = |why: String| Err((name.clone(), bad(why)));
    let Some((plugin, short)) = tool.name.split_once('.') else {
        return fail(format!(
            "{name:?}: a plugin's tool is named <plugin>.<tool>"
        ));
    };
    for part in [plugin, short] {
        if let Some(why) = name_problem(part) {
            return fail(why);
        }
    }
    if tool.name.len() > MAX_NAME {
        return fail(format!(
            "the name has {} characters; a tool name has at most {MAX_NAME}",
            tool.name.len()
        ));
    }
    let owner = tool.owner.parse::<Address>().ok();
    let runs = owner
        .as_ref()
        .is_some_and(|a| a.kind() == Some("plugin") && a.id() == Some(plugin));
    if !runs {
        return fail(format!(
            "{name} must be owned by plugin/{plugin}, not {}",
            tool.owner
        ));
    }
    for (what, text) in [
        ("description", &tool.description),
        (
            "model_doc",
            tool.model_doc.as_ref().unwrap_or(&String::new()),
        ),
    ] {
        if text.len() > MAX_DESCRIPTION {
            return fail(format!(
                "the {what} has {} bytes; a tool's {what} has at most {MAX_DESCRIPTION}",
                text.len()
            ));
        }
    }
    if tool.confirm.as_ref().is_some_and(|c| c.len() > MAX_CONFIRM) {
        return fail(format!(
            "the confirm text has more than {MAX_CONFIRM} bytes"
        ));
    }
    match schema::check(&tool.input_schema_json) {
        Ok(canonical) => tool.input_schema_json = canonical,
        Err(r) => return fail(r.0.to_owned()),
    }
    Ok(tool)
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
    if name.contains('.') {
        return Some(format!(
            "{name:?}: a name with a dot is a plugin's tool; declare it in plugin.toml [tools]"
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

/// `err` worded for a model (plugin API v3 spec 7.3): what failed, its
/// code, and what the model should do, chosen by the code's class and
/// retry in the installed registry, or in the plugin's manifest for a
/// plugin's own code. A code the registry does not know is treated as a
/// bug in H7, as clients treat it.
pub fn model_text(err: &H7Error) -> String {
    if let Some(k) = err.plugin_keys() {
        return worded(err, k.class, k.retry, Some((k.show, &k.title)));
    }
    model_words(err, h7_errors::global().get(err.code()))
}

/// [`model_text`] with the code's spec given, for tests.
pub fn model_words(err: &H7Error, spec: Option<&ErrorSpec>) -> String {
    let (class, retry) = spec.map_or((Class::H7, Retry::No), |s| (s.class, s.retry));
    worded(err, class, retry, spec.map(|s| (s.show, s.title)))
}

/// `err` worded for a model as an error of `class` and `retry`; `shown`
/// is the code's `show` and title, when its keys are known.
fn worded(err: &H7Error, class: Class, retry: Retry, shown: Option<(Show, &str)>) -> String {
    // A code whose message may hold text H7 cannot vet shows its title,
    // to a model as to a window (error codes spec 6.6).
    let what = match shown {
        Some((show, title)) if show != Show::Message || err.message().trim().is_empty() => title,
        _ => err.message(),
    };
    // With no message and no title, say something rather than nothing.
    let what = if what.trim().is_empty() {
        "An error"
    } else {
        what
    };
    let line = what.lines().next().unwrap_or_default().trim_end();
    let what = first_line(line.trim_end_matches('.'));
    let advice = model_advice(class, retry);
    let code = err.code_text();
    if advice.is_empty() {
        format!("{what}: {code}.")
    } else {
        format!("{what}: {code}. {advice}")
    }
}

/// What a model should do about an error of `class`.
fn model_advice(class: Class, retry: Retry) -> &'static str {
    let later = retry != Retry::No;
    match class {
        Class::Input => "The call was not valid; change it before you call again.",
        Class::Grant => "The person's rules do not allow this; do not retry.",
        Class::Config => "H7's settings are wrong; tell the person and do not retry.",
        Class::Setup => "Something the tool needs is missing on this machine; tell the person.",
        Class::Plugin => "This tool is broken; tell the person.",
        Class::H7 => "H7 failed; tell the person and do not retry.",
        Class::Info => "",
        Class::Network | Class::Limit | Class::Transient | Class::Backend if later => {
            "Try again later."
        }
        Class::Network => "The network failed; tell the person.",
        Class::Limit => "A limit was reached; do not retry, tell the person.",
        Class::Transient => "Do not retry now; tell the person.",
        Class::Backend => "The backend failed; tell the person.",
        Class::State if later => "It may work later; check the target again first.",
        Class::State => "The target is not in a state that allows this; check it before you act.",
    }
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
                model_doc: None,
                confirm: None,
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
                Some(ctx.trace()),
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
            // The plugin host keeps `<plugin>.<tool>` in step with
            // plugin.toml; a call cannot remove one.
            if req.name.contains('.') {
                return Ok(t::UnregisterReply { removed: false });
            }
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
                Some(ctx.trace()),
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
            // The caller's input, not the tool, is at fault here.
            match serde_json::from_str::<serde_json::Value>(&req.input_json) {
                Ok(serde_json::Value::Object(_)) => {}
                Ok(_) => {
                    let why = "input_json: a tool's input is a JSON object";
                    return Err(ToolsError::Other(bad_argument(why)));
                }
                Err(e) => {
                    let why = format!("input_json: not JSON: {e}");
                    return Err(ToolsError::Other(bad_argument(why)));
                }
            }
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
    #![allow(clippy::unwrap_used, clippy::expect_used)]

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
    fn a_plugin_tool_is_named_for_the_plugin_that_owns_it() {
        let tool = |name: &str, owner: &str| t::ToolInfo {
            name: name.into(),
            description: "d".into(),
            input_schema_json: r#"{ "type": "object" }"#.into(),
            owner: owner.into(),
            model_doc: None,
            confirm: None,
        };
        let ok = plugin_tool(tool("notes.search", "h7://o/n/plugin/notes")).unwrap();
        assert_eq!(ok.input_schema_json, r#"{"type":"object"}"#, "canonical");
        for (name, owner) in [
            ("search", "h7://o/n/plugin/notes"),
            ("git.search", "h7://o/n/plugin/notes"),
            ("notes.search", "h7://o/n/svc/tools"),
            ("notes.Search", "h7://o/n/plugin/notes"),
            ("notes.a.b", "h7://o/n/plugin/notes"),
            ("notes.search", "not an address"),
        ] {
            assert!(plugin_tool(tool(name, owner)).is_err(), "{name} {owner}");
        }
        let mut long = tool("notes.search", "h7://o/n/plugin/notes");
        long.confirm = Some("x".repeat(MAX_CONFIRM + 1));
        assert!(plugin_tool(long).is_err());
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

    /// One code of each class, worded for a model (golden).
    #[test]
    fn errors_are_worded_for_a_model_by_class() {
        use h7_errors::codes as c;
        let cases = [
            (
                c::BAD_ARGUMENT,
                "path must be a string",
                "path must be a string: h7/bad_argument. The call was not valid; change it before you call again.",
            ),
            (
                c::DENIED,
                "the grant does not allow git.push",
                "the grant does not allow git.push: h7/denied. The person's rules do not allow this; do not retry.",
            ),
            (
                c::CONFIG_INVALID,
                "theme is not a theme",
                "theme is not a theme: h7/config_invalid. H7's settings are wrong; tell the person and do not retry.",
            ),
            (
                c::BACKEND_SPAWN_FAILED,
                "claude was not found",
                "claude was not found: h7/backend_spawn_failed. Something the tool needs is missing on this machine; tell the person.",
            ),
            (
                c::NET_FAILED,
                "https://example.com: timed out",
                "https://example.com: timed out: h7/net_failed. Try again later.",
            ),
            (
                c::GRANT_SENDER_MISMATCH,
                "node a sent as node b",
                "The sender is not the node this link authenticated: h7/grant_sender_mismatch. The network failed; tell the person.",
            ),
            (
                c::BACKEND_ERROR,
                "the CLI said no.",
                "the CLI said no: h7/backend_error. The backend failed; tell the person.",
            ),
            (
                c::PLUGIN_TASK_FAILED,
                "attempt to index nil\n  at init.luau:3",
                "A spawned task raised an error without a code: h7/plugin_task_failed. This tool is broken; tell the person.",
            ),
            (
                c::BACKENDS_UNKNOWN,
                "no backend foo",
                "no backend foo: h7/backends_unknown. The target is not in a state that allows this; check it before you act.",
            ),
            (
                c::BACKEND_LIMITED,
                "the plan limit is hit",
                "the plan limit is hit: h7/backend_limited. Try again later.",
            ),
            (
                c::BUDGET_TOKENS,
                "the token budget is used up",
                "the token budget is used up: h7/budget_tokens. A limit was reached; do not retry, tell the person.",
            ),
            (
                c::BUSY,
                "the actor is busy",
                "the actor is busy: h7/busy. Try again later.",
            ),
            (
                c::INTERNAL,
                "index out of range in fold",
                "Something inside H7 failed: h7/internal. H7 failed; tell the person and do not retry.",
            ),
            (
                c::CANCELLED,
                "the call was cancelled",
                "the call was cancelled: h7/cancelled.",
            ),
        ];
        for (code, message, want) in cases {
            let err = H7Error::new(code, message).with_next("a step written for people");
            assert_eq!(model_text(&err), want, "{code}");
        }
    }

    #[test]
    fn a_plugin_code_is_worded_by_its_manifest_class() {
        use h7_errors::{PluginCode, PluginKeys};
        let raised =
            |text: &str, class: Class, retry: Retry, show: Show, title: &str, message: &str| {
                let keys = PluginKeys {
                    class,
                    retry,
                    show,
                    title: title.to_string(),
                };
                H7Error::plugin(PluginCode::parse(text).unwrap(), keys, message)
            };
        let cases = [
            (
                raised(
                    "github/rate_limited",
                    Class::Network,
                    Retry::Yes,
                    Show::Message,
                    "GitHub is busy",
                    "GitHub said to wait 30 s",
                ),
                "GitHub said to wait 30 s: github/rate_limited. Try again later.",
            ),
            (
                raised(
                    "git/no_repo",
                    Class::Input,
                    Retry::No,
                    Show::Message,
                    "Not a repo",
                    "not a repo",
                ),
                "not a repo: git/no_repo. The call was not valid; change it before you call again.",
            ),
            // A code shown by its title never shows its message.
            (
                raised(
                    "mail/send_failed",
                    Class::Backend,
                    Retry::No,
                    Show::Title,
                    "The mail server refused the message",
                    "rejected: token sk-123 expired",
                ),
                "The mail server refused the message: mail/send_failed. The backend failed; tell the person.",
            ),
            // A blank message falls back to the title.
            (
                raised(
                    "notes/broken",
                    Class::Plugin,
                    Retry::No,
                    Show::Message,
                    "Notes broke",
                    " ",
                ),
                "Notes broke: notes/broken. This tool is broken; tell the person.",
            ),
            // With no title either, it says something.
            (
                raised(
                    "notes/blank",
                    Class::Plugin,
                    Retry::No,
                    Show::Message,
                    "",
                    " ",
                ),
                "An error: notes/blank. This tool is broken; tell the person.",
            ),
        ];
        for (err, want) in cases {
            let err = err.with_next("a step written for people");
            assert_eq!(model_text(&err), want);
        }
    }

    #[test]
    fn a_code_with_no_spec_is_worded_as_a_bug_in_h7() {
        let err = H7Error::new(h7_errors::codes::BUSY, "lost");
        assert_eq!(
            model_words(&err, None),
            "lost: h7/busy. H7 failed; tell the person and do not retry."
        );
    }

    #[test]
    fn no_spec_and_no_message_still_names_the_error() {
        let err = H7Error::new(h7_errors::codes::BUSY, " ");
        assert_eq!(
            model_words(&err, None),
            "An error: h7/busy. H7 failed; tell the person and do not retry."
        );
    }

    #[test]
    fn an_empty_message_gives_the_title() {
        let err = H7Error::new(h7_errors::codes::DENIED, " ");
        let spec = h7_errors::global().get(err.code());
        let title = spec.map(|s| s.title).unwrap_or_default();
        assert_eq!(
            model_words(&err, spec),
            format!("{title}: h7/denied. The person's rules do not allow this; do not retry.")
        );
    }

    #[test]
    fn a_long_message_keeps_its_first_line_cut_short() {
        let err = H7Error::new(h7_errors::codes::BAD_ARGUMENT, "x".repeat(MAX_WHY + 1));
        let text = model_text(&err);
        assert!(
            text.starts_with(&format!("{}...: h7/bad_argument.", "x".repeat(MAX_WHY))),
            "{text}"
        );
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
