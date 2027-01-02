//! The context service (plugin API v3 23.3): sources of context that
//! plugins provide, searched and fetched by clients and the agent.
//!
//! - **Sources.** A plugin declares each source as `[context.<name>]` in
//!   its manifest and serves it with `Context:Provide`. The service names
//!   it `<plugin>.<name>`, so many providers coexist. A caller may also
//!   use the bare name when one plugin alone provides it.
//! - **Providers.** The plugin host answers through the [`Providers`]
//!   port: it lists the sources, wakes a lazy provider on its first
//!   search, and runs `Search` and `Fetch` in the provider under their
//!   deadlines ([`SEARCH_MS`], [`FETCH_MS`]). A provider that fails gives
//!   no results and is its author's fault; one that does not answer in
//!   time fails `h7/context_timeout`.
//! - **Limits.** A search gives at most [`MAX_RESULTS`]; an item's text is
//!   cut at [`MAX_TEXT`], with `truncated` set.
//!
//! Until the plugin host starts, and after it stops, there are no sources.

use std::sync::{Arc, PoisonError, RwLock};

use h7_kernel::Address;
use h7_services_api::context::{self, ContextService};
use h7_services_api::errors::ContextError;
use h7_services_api::pb::context as c;
use h7_services_api::pb::intents::AskChoice;
use h7_services_api::rt;
use h7_services_host::{CallCtx, Hosted, bad_argument};

/// The schema key.
pub const KEY: &str = "context";
/// Results one search gives, and the default limit.
pub const MAX_RESULTS: u32 = 50;
/// Bytes of text one item holds.
pub const MAX_TEXT: usize = 64 * 1024;
/// How long a provider's `Search` may take.
pub const SEARCH_MS: u64 = 1_000;
/// How long a provider's `Fetch` may take.
pub const FETCH_MS: u64 = 5_000;
/// The kinds of item a source may give: the kinds of a context chip.
pub const KINDS: &[&str] = &["text", "diff", "log"];
/// A kind kept for later (plugin API v3 18.1): no source may give it.
pub const RESERVED_KIND: &str = "skill";

/// What the service needs from the plugin host.
pub trait Providers: Send + Sync + 'static {
    /// Every source of every plugin that may run, by id.
    fn sources(&self) -> Vec<c::ContextSource>;
    /// Runs `source`'s `Search` with `query` for `thread`, and gives at
    /// most `limit` choices. A provider that fails gives none.
    fn search<'a>(
        &'a self,
        source: &'a c::ContextSource,
        query: &'a str,
        limit: u32,
        thread: &'a str,
    ) -> rt::BoxFuture<'a, Result<Vec<AskChoice>, ContextError>>;
    /// Runs `source`'s `Fetch` with `id` for `thread`. The text is cut at
    /// [`MAX_TEXT`].
    fn fetch<'a>(
        &'a self,
        source: &'a c::ContextSource,
        id: &'a str,
        thread: &'a str,
    ) -> rt::BoxFuture<'a, Result<c::ContextItem, ContextError>>;
}

/// The host's port, set once it starts.
#[derive(Default)]
pub struct Context {
    providers: RwLock<Option<Arc<dyn Providers>>>,
}

impl Context {
    pub fn new() -> Context {
        Context::default()
    }

    /// The plugin host, or `None` when it stops.
    pub fn set(&self, providers: Option<Arc<dyn Providers>>) {
        *self
            .providers
            .write()
            .unwrap_or_else(PoisonError::into_inner) = providers;
    }

    fn providers(&self) -> Option<Arc<dyn Providers>> {
        self.providers
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Every source, sorted by id.
    fn listed(&self) -> Vec<c::ContextSource> {
        let mut out = self.providers().map(|p| p.sources()).unwrap_or_default();
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }
}

/// The source `asked` names among `all`: by id, or by name when one
/// plugin alone provides it.
pub fn resolve(all: &[c::ContextSource], asked: &str) -> Result<c::ContextSource, ContextError> {
    if let Some(s) = all.iter().find(|s| s.id == asked) {
        return Ok(s.clone());
    }
    let named: Vec<&c::ContextSource> = all.iter().filter(|s| s.name == asked).collect();
    match named.as_slice() {
        [one] => Ok((*one).clone()),
        [] => Err(ContextError::ContextUnknownSource {
            name: asked.to_owned(),
            why: String::new(),
        }),
        many => Err(ContextError::ContextUnknownSource {
            name: asked.to_owned(),
            why: format!(
                "; {} plugins provide it, so name it by id: {}",
                many.len(),
                many.iter()
                    .map(|s| s.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }),
    }
}

/// `text` cut at [`MAX_TEXT`] bytes, on a character boundary, and whether
/// it was cut.
pub fn cut(text: String) -> (String, bool) {
    if text.len() <= MAX_TEXT {
        return (text, false);
    }
    let mut end = MAX_TEXT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut text = text;
    text.truncate(end);
    (text, true)
}

/// The limit a search asks for, within [`MAX_RESULTS`].
pub fn limit_of(asked: Option<u32>) -> u32 {
    asked.unwrap_or(MAX_RESULTS).min(MAX_RESULTS)
}

/// A thread's address as written, or the caller's fault.
fn thread_of(thread: &str) -> Result<String, ContextError> {
    thread
        .parse::<Address>()
        .map(|a| a.to_string())
        .map_err(|e| ContextError::Other(bad_argument(format!("thread: {e}"))))
}

impl ContextService<CallCtx> for Context {
    fn sources<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        req: c::SourcesRequest,
    ) -> rt::BoxFuture<'a, Result<c::SourcesReply, ContextError>> {
        Box::pin(async move {
            thread_of(&req.thread)?;
            Ok(c::SourcesReply {
                sources: self.listed(),
            })
        })
    }

    fn search<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        req: c::SearchRequest,
    ) -> rt::BoxFuture<'a, Result<c::SearchReply, ContextError>> {
        Box::pin(async move {
            let thread = thread_of(&req.thread)?;
            let source = resolve(&self.listed(), &req.source)?;
            let limit = limit_of(req.limit);
            let Some(providers) = self.providers() else {
                return Ok(c::SearchReply::default());
            };
            let mut choices = providers
                .search(&source, &req.query, limit, &thread)
                .await?;
            choices.truncate(limit as usize);
            Ok(c::SearchReply { choices })
        })
    }

    fn fetch<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        req: c::FetchRequest,
    ) -> rt::BoxFuture<'a, Result<c::FetchReply, ContextError>> {
        Box::pin(async move {
            let thread = thread_of(&req.thread)?;
            let source = resolve(&self.listed(), &req.source)?;
            let Some(providers) = self.providers() else {
                return Err(ContextError::ContextUnknownSource {
                    name: req.source,
                    why: String::new(),
                });
            };
            let mut item = providers.fetch(&source, &req.id, &thread).await?;
            // The host cuts it too; a port that did not is held to it here.
            let (text, cut_now) = cut(std::mem::take(&mut item.text));
            item.text = text;
            item.truncated |= cut_now;
            Ok(c::FetchReply { item: Some(item) })
        })
    }
}

impl Hosted for Context {
    fn key(&self) -> &'static str {
        KEY
    }

    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        method: &str,
        args: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        context::dispatch(self, ctx, method, args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(plugin: &str, name: &str) -> c::ContextSource {
        c::ContextSource {
            id: format!("{plugin}.{name}"),
            plugin: plugin.to_owned(),
            name: name.to_owned(),
            ..c::ContextSource::default()
        }
    }

    #[test]
    fn a_source_is_found_by_id_or_by_a_name_one_plugin_provides() {
        let all = [
            source("jira", "tickets"),
            source("git", "diff"),
            source("gh", "tickets"),
        ];
        assert_eq!(
            resolve(&all, "git.diff").map(|s| s.id).ok(),
            Some("git.diff".into())
        );
        assert_eq!(
            resolve(&all, "diff").map(|s| s.id).ok(),
            Some("git.diff".into())
        );
        let why = match resolve(&all, "tickets") {
            Err(ContextError::ContextUnknownSource { why, .. }) => why,
            other => format!("{other:?}"),
        };
        assert!(why.contains("2 plugins provide it"), "{why}");
        assert!(why.contains("jira.tickets, gh.tickets"), "{why}");
        assert!(matches!(
            resolve(&all, "nope"),
            Err(ContextError::ContextUnknownSource { .. })
        ));
    }

    #[test]
    fn text_is_cut_at_64_kb_on_a_character() {
        let (short, cut_now) = cut("abc".into());
        assert_eq!((short.as_str(), cut_now), ("abc", false));
        let (long, cut_now) = cut("é".repeat(MAX_TEXT));
        assert!(cut_now);
        assert!(long.len() <= MAX_TEXT && long.len() >= MAX_TEXT - 1);
        let (exact, cut_now) = cut("x".repeat(MAX_TEXT));
        assert_eq!((exact.len(), cut_now), (MAX_TEXT, false));
    }

    #[test]
    fn a_limit_is_at_most_50() {
        assert_eq!(limit_of(None), 50);
        assert_eq!(limit_of(Some(5)), 5);
        assert_eq!(limit_of(Some(500)), 50);
    }
}
