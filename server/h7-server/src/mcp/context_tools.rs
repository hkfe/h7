//! H7's context tools (plugin API v3 23.3): the agent pulls context from
//! the sources plugins provide, when it needs it, instead of only being
//! handed chips before a message.
//!
//! - **Which.** `h7.context_sources` lists the sources.
//!   `h7.context_search` searches one and gives ids. `h7.context_fetch`
//!   fetches one item's text. They run on the context service
//!   (`svc/context`), so they read across plugins: they are core, not a
//!   plugin's.
//! - **Described.** Each listing reads the sources again, and the tools'
//!   descriptions carry each source's `model_doc`, so the agent knows what
//!   to search where.
//! - **How served.** [`WithContext`] lists them beside the thread's other
//!   tools and runs them itself. The MCP endpoint serves that list to
//!   every backend that reads it (`h7_context_search` on the wire), on
//!   whatever backend the thread is on: a thread that moves keeps them.
//!   The `api` backend's native list should be built on the same source.
//! - **Gate.** Each is a `look` tool (`h7_backend_contract::H7_LOOK_TOOLS`)
//!   and passes the thread's gate like any tool call, `tool.check`
//!   included: the endpoint gates it on an `asked` backend, the backend's
//!   own request on an `all` backend.
//! - **Cap and taint.** Before a fetch the thread is asked for room
//!   (`h7_threads::context::PullRoom`), so no provider fetches past the
//!   cap. The fetched item goes to the thread
//!   (`h7_threads::context::PullContext`) before the agent gets it. The
//!   thread holds the turn to its cap (the setting `context/max_per_turn`,
//!   16 items by default, and 256 KB), refusing past it with
//!   `h7/context_turn_cap`, and logs the text tainted as the plugin's
//!   output.

use std::sync::Arc;
use std::time::Duration;

use h7_errors::H7Error;
use h7_kernel::store::BoxFuture;
use h7_kernel::{Address, Body, Grant};
use h7_services_api::pb::context as c;
use h7_services_api::pb::intents::AskChoice;
use h7_services_api::pb::tools as t;
use h7_threads::context::{PullContext, PullRoom};
use h7_threads::msg::ThreadReply;
use h7_threads::system::Caller;
use prost::Message;
use serde_json::{Value, json};

use super::{McpError, ToolSource, service_call};

/// Lists the context sources.
pub const CONTEXT_SOURCES: &str = "h7.context_sources";
/// Searches one source.
pub const CONTEXT_SEARCH: &str = "h7.context_search";
/// Fetches one item.
pub const CONTEXT_FETCH: &str = "h7.context_fetch";

/// Every context tool, in the order they are listed.
pub const NAMES: [&str; 3] = [CONTEXT_SOURCES, CONTEXT_SEARCH, CONTEXT_FETCH];

/// Whether `name` is one of H7's context tools.
pub fn is_context(name: &str) -> bool {
    NAMES.contains(&name)
}

/// How long a call to the context service or the thread may take. A
/// provider answers a search in 1 s and a fetch in 5 s.
const WAIT: Duration = Duration::from_secs(15);

/// What the context tools need from the server.
pub trait ContextPort: Send + Sync + 'static {
    /// Every source the plugins provide, as `context.sources` gives them.
    fn sources<'a>(
        &'a self,
        thread: &'a Address,
    ) -> BoxFuture<'a, Result<Vec<c::ContextSource>, McpError>>;
    /// `context.search`.
    fn search<'a>(
        &'a self,
        thread: &'a Address,
        source: &'a str,
        query: &'a str,
        limit: Option<u32>,
    ) -> BoxFuture<'a, Result<Vec<AskChoice>, McpError>>;
    /// `context.fetch`.
    fn fetch<'a>(
        &'a self,
        thread: &'a Address,
        source: &'a str,
        id: &'a str,
    ) -> BoxFuture<'a, Result<c::ContextItem, McpError>>;
    /// Asks `thread` whether its turn may fetch one more item: `Ok`, else
    /// the thread's coded refusal (`h7/context_turn_cap`).
    fn room<'a>(&'a self, thread: &'a Address) -> BoxFuture<'a, Result<(), McpError>>;
    /// Tells `thread` its agent fetched `pull`: `Ok` when the agent may
    /// have it, else the thread's coded refusal (`h7/context_turn_cap`).
    fn pulled<'a>(
        &'a self,
        thread: &'a Address,
        pull: PullContext,
    ) -> BoxFuture<'a, Result<(), McpError>>;
}

/// The plugin that provides source `id` (`<plugin>.<name>`). A plugin's
/// name has no dot.
pub fn plugin_of(id: &str) -> &str {
    id.split_once('.').map_or(id, |(plugin, _)| plugin)
}

/// The sources as the agent reads them: one line each, `id: model_doc`.
fn source_lines(sources: &[c::ContextSource]) -> String {
    if sources.is_empty() {
        return String::from("No plugin provides a source now.");
    }
    let lines: Vec<String> = (sources.iter())
        .map(|s| {
            let doc = if s.model_doc.is_empty() {
                &s.doc
            } else {
                &s.model_doc
            };
            format!("- {}: {}", s.id, one_line(doc))
        })
        .collect();
    format!("Sources:\n{}", lines.join("\n"))
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

const SOURCE_DOC: &str = "A source's id, as h7_context_sources lists it.";

/// The context tools as `svc/tools` describes a tool, described with
/// `sources`. `owner` is who runs them: the endpoint's address.
pub fn infos(owner: &str, sources: &[c::ContextSource]) -> Vec<t::ToolInfo> {
    let lines = source_lines(sources);
    let none = json!({
        "type": "object",
        "properties": {},
        "additionalProperties": false,
    });
    let search = json!({
        "type": "object",
        "properties": {
            "source": {"type": "string", "description": SOURCE_DOC},
            "query": {
                "type": "string",
                "description": "What to look for. Empty for what the source offers first.",
            },
            "limit": {
                "type": "integer",
                "minimum": 1,
                "maximum": 50,
                "description": "At most this many results; 50 when left out.",
            },
        },
        "required": ["source"],
        "additionalProperties": false,
    });
    let fetch = json!({
        "type": "object",
        "properties": {
            "source": {"type": "string", "description": SOURCE_DOC},
            "id": {"type": "string", "description": "An item's id, as a search gave it."},
        },
        "required": ["source", "id"],
        "additionalProperties": false,
    });
    let info = |name: &str, description: &str, model_doc: String, schema: &Value, confirm: &str| {
        t::ToolInfo {
            name: name.to_owned(),
            description: description.to_owned(),
            input_schema_json: schema.to_string(),
            owner: owner.to_owned(),
            model_doc: Some(model_doc),
            confirm: Some(confirm.to_owned()),
        }
    };
    vec![
        info(
            CONTEXT_SOURCES,
            "List the context sources your plugins provide.",
            format!(
                "List the context sources H7's plugins provide (tickets, docs, the current \
                 diff and more), each with its id, what it holds and the kinds of item it \
                 gives. Search one with h7_context_search.\n{lines}"
            ),
            &none,
            "List context sources",
        ),
        info(
            CONTEXT_SEARCH,
            "Search a context source.",
            format!(
                "Search one context source for items that match a query. Returns each \
                 item's id and label; fetch one with h7_context_fetch.\n{lines}"
            ),
            &search,
            "Search {source} for {query}",
        ),
        info(
            CONTEXT_FETCH,
            "Fetch an item from a context source.",
            format!(
                "Fetch one item from a context source by the id a search gave: its title \
                 and text, at most 64 KB (truncated is true when it was cut). A turn \
                 fetches at most 256 KB, and 16 items unless the person set another \
                 limit.\n{lines}"
            ),
            &fetch,
            "Fetch {id} from {source}",
        ),
    ]
}

/// Runs the context tools on a [`ContextPort`].
pub struct ContextTools {
    pub port: Arc<dyn ContextPort>,
    /// Who runs them, as listed: the endpoint's address.
    pub owner: String,
}

/// Why a context tool's input is not what it takes.
fn bad_input(why: String) -> McpError {
    McpError::Tools {
        code: h7_errors::codes::BAD_ARGUMENT.as_str().to_owned(),
        message: why,
    }
}

/// The string `key` of `input`; `None` when it is left out.
fn text_of<'a>(input: &'a Value, key: &str) -> Result<Option<&'a str>, McpError> {
    match input.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(bad_input(format!("{key} is a string"))),
    }
}

fn needed<'a>(input: &'a Value, key: &str) -> Result<&'a str, McpError> {
    text_of(input, key)?.ok_or_else(|| bad_input(format!("give {key}")))
}

impl ContextTools {
    /// The tools as listed for `thread`. When the sources cannot be read
    /// the tools are still listed, with none named.
    pub async fn infos(&self, thread: &Address) -> Vec<t::ToolInfo> {
        let sources = match self.port.sources(thread).await {
            Ok(sources) => sources,
            Err(e) => {
                tracing::warn!(thread = %thread, code = %h7_errors::Coded::code(&e),
                    "the context tools are listed without their sources: {e}");
                Vec::new()
            }
        };
        infos(&self.owner, &sources)
    }

    /// Runs the context tool `name` with `input` for `thread`: its output
    /// and whether that output is an error. `None` when `name` is no
    /// context tool.
    pub async fn run(&self, name: &str, input: &Value, thread: &Address) -> Option<(String, bool)> {
        if !is_context(name) {
            return None;
        }
        Some(match self.answer(name, input, thread).await {
            Ok(out) => (out.to_string(), false),
            Err(e) => (h7_svc_tools::model_text(&H7Error::from(e)), true),
        })
    }

    async fn answer(&self, name: &str, input: &Value, thread: &Address) -> Result<Value, McpError> {
        match name {
            CONTEXT_SOURCES => {
                let sources = self.port.sources(thread).await?;
                let listed: Vec<Value> = (sources.iter())
                    .map(|s| {
                        json!({
                            "id": s.id,
                            "doc": s.doc,
                            "model_doc": s.model_doc,
                            "kinds": s.kinds,
                        })
                    })
                    .collect();
                Ok(json!({"sources": listed}))
            }
            CONTEXT_SEARCH => {
                let source = needed(input, "source")?;
                let query = text_of(input, "query")?.unwrap_or_default();
                let limit = match input.get("limit") {
                    None | Some(Value::Null) => None,
                    Some(v) => Some(
                        (v.as_u64())
                            .and_then(|n| u32::try_from(n).ok())
                            .filter(|n| (1..=50).contains(n))
                            .ok_or_else(|| bad_input("limit is 1 to 50".into()))?,
                    ),
                };
                let found = self.port.search(thread, source, query, limit).await?;
                let items: Vec<Value> = (found.iter())
                    .map(|a| {
                        let mut item = json!({"id": a.id, "label": a.label});
                        if let Some(detail) = &a.detail {
                            item["detail"] = json!(detail);
                        }
                        item
                    })
                    .collect();
                Ok(json!({"source": source, "items": items}))
            }
            _ => {
                let source = needed(input, "source")?;
                let id = needed(input, "id")?;
                // No provider fetches for a turn that has fetched enough.
                self.port.room(thread).await?;
                let item = self.port.fetch(thread, source, id).await?;
                let source = if item.source.is_empty() {
                    source.to_owned()
                } else {
                    item.source.clone()
                };
                let out = json!({
                    "source": source,
                    "id": item.id,
                    "kind": item.kind,
                    "title": item.title,
                    "truncated": item.truncated,
                    "text": item.text,
                });
                let pull = PullContext {
                    plugin: plugin_of(&source).to_owned(),
                    source,
                    id: item.id,
                    kind: item.kind,
                    title: item.title,
                    text: item.text,
                    truncated: item.truncated,
                };
                // The thread counts it and logs it first: past the cap (in
                // bytes, or in items when two fetches ran at once) the
                // agent does not get the text.
                self.port.pulled(thread, pull).await?;
                Ok(out)
            }
        }
    }
}

/// A tool source with H7's context tools beside the inner source's
/// tools. A listed tool of the inner source with a context tool's name is
/// dropped: no plugin may be named `h7`.
pub struct WithContext {
    pub context: ContextTools,
    pub inner: Arc<dyn ToolSource>,
}

impl ToolSource for WithContext {
    /// Without a thread the sources are not read: the tools are listed
    /// with none named.
    fn list(&self) -> BoxFuture<'_, Result<Vec<t::ToolInfo>, McpError>> {
        Box::pin(async move {
            let mut tools = infos(&self.context.owner, &[]);
            let inner = self.inner.list().await?;
            tools.extend(inner.into_iter().filter(|t| !is_context(&t.name)));
            Ok(tools)
        })
    }

    fn list_for<'a>(
        &'a self,
        thread: &'a Address,
    ) -> BoxFuture<'a, Result<Vec<t::ToolInfo>, McpError>> {
        Box::pin(async move {
            let mut tools = self.context.infos(thread).await;
            let inner = self.inner.list_for(thread).await?;
            tools.extend(inner.into_iter().filter(|t| !is_context(&t.name)));
            Ok(tools)
        })
    }

    fn invoke<'a>(
        &'a self,
        name: &'a str,
        input_json: &'a str,
        thread: &'a Address,
    ) -> BoxFuture<'a, Result<(String, bool), McpError>> {
        Box::pin(async move {
            if !is_context(name) {
                return self.inner.invoke(name, input_json, thread).await;
            }
            let input = serde_json::from_str::<Value>(input_json).unwrap_or(Value::Null);
            match self.context.run(name, &input, thread).await {
                Some(answer) => Ok(answer),
                None => self.inner.invoke(name, input_json, thread).await,
            }
        })
    }
}

/// The context service and the threads through the kernel, with the
/// endpoint's own grant (`context:read`).
pub struct NodeContext {
    pub caller: Arc<Caller>,
    /// `svc/context`.
    pub at: Address,
    pub grant: Grant,
}

impl NodeContext {
    async fn call(&self, method: &str, args: Vec<u8>) -> Result<Vec<u8>, McpError> {
        service_call(&self.caller, &self.at, &self.grant, method, args, WAIT).await
    }

    /// Sends `thread` `body`: `Ok` when it accepts, else its coded
    /// refusal. `lost` is said when no answer comes.
    async fn tell(&self, thread: &Address, body: Body, lost: &'static str) -> Result<(), McpError> {
        let got = self.caller.call(thread, body, self.grant.clone(), WAIT);
        match got.await?.take::<ThreadReply>() {
            Ok(ThreadReply::Accepted) => Ok(()),
            Ok(ThreadReply::Failed { code, message }) => Err(McpError::Tools {
                code: code.to_owned(),
                message,
            }),
            _ => Err(McpError::bad_reply(lost)),
        }
    }
}

impl ContextPort for NodeContext {
    fn sources<'a>(
        &'a self,
        thread: &'a Address,
    ) -> BoxFuture<'a, Result<Vec<c::ContextSource>, McpError>> {
        Box::pin(async move {
            let req = c::SourcesRequest {
                thread: thread.to_string(),
            };
            let bytes = self.call("sources", req.encode_to_vec()).await?;
            let reply = c::SourcesReply::decode(bytes.as_slice()).map_err(McpError::undecoded)?;
            Ok(reply.sources)
        })
    }

    fn search<'a>(
        &'a self,
        thread: &'a Address,
        source: &'a str,
        query: &'a str,
        limit: Option<u32>,
    ) -> BoxFuture<'a, Result<Vec<AskChoice>, McpError>> {
        Box::pin(async move {
            let req = c::SearchRequest {
                thread: thread.to_string(),
                source: source.to_owned(),
                query: query.to_owned(),
                limit,
            };
            let bytes = self.call("search", req.encode_to_vec()).await?;
            let reply = c::SearchReply::decode(bytes.as_slice()).map_err(McpError::undecoded)?;
            Ok(reply.choices)
        })
    }

    fn fetch<'a>(
        &'a self,
        thread: &'a Address,
        source: &'a str,
        id: &'a str,
    ) -> BoxFuture<'a, Result<c::ContextItem, McpError>> {
        Box::pin(async move {
            let req = c::FetchRequest {
                thread: thread.to_string(),
                source: source.to_owned(),
                id: id.to_owned(),
            };
            let bytes = self.call("fetch", req.encode_to_vec()).await?;
            let reply = c::FetchReply::decode(bytes.as_slice()).map_err(McpError::undecoded)?;
            reply
                .item
                .ok_or_else(|| McpError::bad_reply("a fetch with no item"))
        })
    }

    fn room<'a>(&'a self, thread: &'a Address) -> BoxFuture<'a, Result<(), McpError>> {
        Box::pin(self.tell(thread, Body::local(PullRoom), "no answer to a room check"))
    }

    fn pulled<'a>(
        &'a self,
        thread: &'a Address,
        pull: PullContext,
    ) -> BoxFuture<'a, Result<(), McpError>> {
        Box::pin(self.tell(thread, Body::local(pull), "no answer to a pulled item"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(plugin: &str, name: &str, model_doc: &str) -> c::ContextSource {
        c::ContextSource {
            id: format!("{plugin}.{name}"),
            plugin: plugin.to_owned(),
            name: name.to_owned(),
            doc: format!("{name} for people"),
            model_doc: model_doc.to_owned(),
            kinds: vec!["text".into()],
        }
    }

    #[test]
    fn the_names_are_the_look_tools_the_gate_knows() {
        assert_eq!(NAMES, h7_backend_contract::H7_LOOK_TOOLS);
        for name in NAMES {
            let wire = super::super::server::mcp_name(name);
            assert_eq!(wire, Some(name.replace('.', "_")), "{name}");
        }
    }

    #[test]
    fn each_description_carries_every_sources_model_doc() {
        let sources = [
            source("git", "diff", "The current diff,\n staged and unstaged."),
            source("jira", "tickets", ""),
        ];
        let listed = infos("h7://you/laptop/system/mcp", &sources);
        let names: Vec<&str> = listed.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, NAMES);
        for t in &listed {
            let doc = t.model_doc.as_deref().unwrap_or_default();
            assert!(
                doc.contains("- git.diff: The current diff, staged and unstaged."),
                "{doc}"
            );
            // No model_doc: the person's doc stands in.
            assert!(doc.contains("- jira.tickets: tickets for people"), "{doc}");
            let schema: Value = serde_json::from_str(&t.input_schema_json).unwrap_or_default();
            assert_eq!(schema["type"], "object", "{}", t.name);
        }
        let empty = infos("h7://you/laptop/system/mcp", &[]);
        let doc = empty[1].model_doc.as_deref().unwrap_or_default();
        assert!(doc.contains("No plugin provides a source now."), "{doc}");
    }

    #[test]
    fn a_source_names_its_plugin() {
        assert_eq!(plugin_of("git.diff"), "git");
        assert_eq!(plugin_of("my-notes.all.of.them"), "my-notes");
        assert_eq!(plugin_of("bare"), "bare");
    }
}
