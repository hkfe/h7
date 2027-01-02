//! Context chips (`attach_context`, `remove_context`; 0.5's Prompt.Attach,
//! design spec 10.4): context a plugin or a client adds to a thread's next
//! message.
//!
//! - Each is logged (`thread.context_attached`) and shows as a Context
//!   node under the Thread, so every window sees it.
//! - The next message from a person or a plugin takes them: each goes
//!   before the message's text as `<context source="<title>">` ...
//!   `</context>` (0.5's form, which clients read back as tags), then
//!   `thread.context_removed` drops it. A slash command takes none.
//! - At most [`MAX_CHIPS`] per thread and [`MAX_BODY`] bytes of body.
//!
//! Context the agent pulls (plugin API v3 23.3) is counted here too. H7's
//! context tools ask the thread for room ([`PullRoom`]) before each
//! fetch, then send it a [`PullContext`] with the item. The thread holds
//! the turn to [`PullCap`] (the catalog setting `context/max_per_turn`,
//! 16 items by default, and 256 KB of text) and logs the item as
//! `thread.context_pulled`, tainted as a plugin's output.

use h7_errors::codes;
use h7_kernel::{ActorFault, Body, Ctx, taint};
use h7_services_api::{pb, rt};
use prost::Message;
use serde::{Deserialize, Serialize};

use crate::ThreadError;
use crate::actor::ThreadActor;
use crate::calls::{failed, ok};
use crate::kinds::thread as tk;
use crate::msg::ThreadReply;

/// The most chips one thread holds.
pub const MAX_CHIPS: usize = 8;
/// The longest body, in bytes.
pub const MAX_BODY: usize = 64 * 1024;
/// The longest title, in characters.
pub const MAX_TITLE: usize = 80;
/// What a chip's body is, for a client's pager; empty means `text`.
pub const KINDS: [&str; 3] = ["text", "diff", "log"];

/// A chip on a thread, as `thread.context_attached` logged it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chip {
    /// A number, unique in the thread.
    pub id: String,
    pub title: String,
    pub kind: String,
    pub body: String,
}

impl From<pb::thread::ContextChip> for Chip {
    fn from(c: pb::thread::ContextChip) -> Chip {
        Chip {
            id: c.id,
            title: c.title,
            kind: c.kind,
            body: c.body,
        }
    }
}

/// `title` as one line, cut to [`MAX_TITLE`] characters.
pub fn clean_title(title: &str) -> String {
    let line: String = title
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    line.trim().chars().take(MAX_TITLE).collect()
}

const OPEN: &str = "<context source=\"";
const CLOSE: &str = "</context>";

/// `text` with each chip's block before it. A message's own text never
/// reads back as a block (see [`own_text`]).
pub fn with_context(chips: &[Chip], text: &str) -> String {
    let text = own_text(text);
    let mut out = String::new();
    for chip in chips {
        out.push_str(OPEN);
        out.push_str(&escape_attr(&chip.title));
        out.push_str("\">\n");
        // A body cannot end its block early.
        out.push_str(&escape_close(&chip.body));
        out.push('\n');
        out.push_str(CLOSE);
        out.push_str("\n\n");
    }
    out.push_str(&text);
    out
}

/// `text`, its first `<` written `&lt;` when it starts as a block would:
/// text a person types is never shown as a chip's tag.
pub fn own_text(text: &str) -> String {
    match text.strip_prefix('<') {
        Some(rest) if text.starts_with(OPEN) => format!("&lt;{rest}"),
        _ => text.to_owned(),
    }
}

/// `body` with the `<` of each `</context` (any case) written `&lt;`.
fn escape_close(body: &str) -> String {
    const TAG: &[u8] = b"</context";
    let bytes = body.as_bytes();
    let mut out = String::with_capacity(body.len());
    let mut from = 0;
    let mut at = 0;
    while at + TAG.len() <= bytes.len() {
        if bytes[at..at + TAG.len()].eq_ignore_ascii_case(TAG) {
            out.push_str(&body[from..at]);
            out.push_str("&lt;");
            from = at + 1;
            at += TAG.len();
        } else {
            at += 1;
        }
    }
    out.push_str(&body[from..]);
    out
}

fn escape_attr(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn bad_argument(message: impl Into<String>, next: &str) -> rt::ServiceError {
    // The plugin runtime owns the code; the text is shared.
    rt::ServiceError::new(h7_errors::codes::BAD_ARGUMENT.as_str(), message, next)
}

impl ThreadActor {
    /// `thread.attach_context`: the chip's id.
    pub(crate) async fn attach_context(
        &mut self,
        ctx: &Ctx,
        req: pb::thread::AttachContextRequest,
    ) -> Result<Option<Body>, ActorFault> {
        Ok(match self.add_chip(ctx, req).await? {
            Ok(id) => ok(pb::thread::AttachContextReply { id }.encode_to_vec()),
            Err(e) => failed(e),
        })
    }

    /// Attaches a chip: its id, or why the thread refuses it.
    pub(crate) async fn add_chip(
        &mut self,
        ctx: &Ctx,
        req: pb::thread::AttachContextRequest,
    ) -> Result<Result<String, rt::ServiceError>, ActorFault> {
        if let Err(e) = self.settable_now() {
            return Ok(Err(e));
        }
        let title = clean_title(&req.title);
        if title.is_empty() {
            return Ok(Err(bad_argument("a chip needs a title", "give it a title")));
        }
        let kind = if req.kind.is_empty() {
            KINDS[0].to_owned()
        } else {
            req.kind
        };
        if !KINDS.contains(&kind.as_str()) {
            return Ok(Err(bad_argument(
                format!("a chip's kind is one of {}, not {kind}", KINDS.join(", ")),
                "leave the kind empty for text",
            )));
        }
        if req.body.len() > MAX_BODY {
            return Ok(Err(bad_argument(
                format!("a chip's body is at most {} KiB", MAX_BODY / 1024),
                "attach a shorter body",
            )));
        }
        if self.state.chips.len() >= MAX_CHIPS {
            return Ok(Err(bad_argument(
                format!("a thread holds at most {MAX_CHIPS} chips"),
                "remove a chip or send a message first",
            )));
        }
        let id = (self.state.chip_seq + 1).to_string();
        let ev = pb::thread::ContextAttachedEvent {
            chip: Some(pb::thread::ContextChip {
                id: id.clone(),
                title,
                kind,
                body: req.body,
            }),
        };
        self.append(ctx, tk::CONTEXT_ATTACHED, ev.encode_to_vec())
            .await?;
        Ok(Ok(id))
    }

    /// `thread.remove_context`: false when the chip is gone already
    /// (sent, or removed by another window).
    pub(crate) async fn remove_context(
        &mut self,
        ctx: &Ctx,
        id: &str,
    ) -> Result<Option<Body>, ActorFault> {
        if self.state.created.is_none() {
            return Ok(self.not_created());
        }
        let removed = self.state.chips.iter().any(|c| c.id == id);
        if removed {
            self.drop_chip(ctx, id).await?;
        }
        Ok(ok(
            pb::thread::RemoveContextReply { removed }.encode_to_vec()
        ))
    }

    async fn drop_chip(&mut self, ctx: &Ctx, id: &str) -> Result<(), ActorFault> {
        let ev = pb::thread::ContextRemovedEvent { id: id.to_owned() };
        self.append(ctx, tk::CONTEXT_REMOVED, ev.encode_to_vec())
            .await
    }

    /// The chips a message takes (none for a slash command), and its text
    /// with their blocks before it.
    pub(crate) fn take_chips(&self, text: &str) -> (Vec<String>, String) {
        if self.state.chips.is_empty() || text.starts_with('/') {
            return (Vec::new(), text.to_owned());
        }
        let ids = self.state.chips.iter().map(|c| c.id.clone()).collect();
        (ids, with_context(&self.state.chips, text))
    }

    /// Drops the chips of `ids` the thread still holds: a plugin added
    /// them for a message that did not go.
    pub(crate) async fn chips_unsent(
        &mut self,
        ctx: &Ctx,
        ids: &[String],
    ) -> Result<(), ActorFault> {
        for id in ids {
            if self.state.chips.iter().any(|c| &c.id == id) {
                self.drop_chip(ctx, id).await?;
            }
        }
        Ok(())
    }

    /// A message took these chips: they go.
    pub(crate) async fn chips_sent(&mut self, ctx: &Ctx, ids: &[String]) -> Result<(), ActorFault> {
        for id in ids {
            self.drop_chip(ctx, id).await?;
        }
        Ok(())
    }
}

/// Items the agent fetches in one turn when the setting
/// `context/max_per_turn` is unset (the catalog's default).
pub const PULL_ITEMS: u32 = 16;
/// Bytes of fetched text in one turn.
pub const PULL_BYTES: usize = 256 * 1024;

/// How much context the agent may fetch in one turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PullCap {
    /// Items: the setting `context/max_per_turn`.
    pub items: u32,
    /// Bytes of text.
    pub bytes: usize,
}

impl Default for PullCap {
    fn default() -> PullCap {
        PullCap::items(PULL_ITEMS)
    }
}

impl PullCap {
    /// The cap of `items` a turn and [`PULL_BYTES`].
    pub fn items(items: u32) -> PullCap {
        PullCap {
            items,
            bytes: PULL_BYTES,
        }
    }
}

/// What the agent fetched in the running turn. Memory only: each turn
/// starts again at none.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pulled {
    pub items: u32,
    pub bytes: usize,
}

impl Pulled {
    /// Whether one more item fits under `cap`, before it is fetched; why
    /// not, as `h7/context_turn_cap`'s message. Nothing is counted.
    pub fn room(&self, cap: PullCap) -> Result<(), String> {
        if self.items >= cap.items {
            let what = format!("{} items", self.items);
            return Err(cap_message(&what, u64::from(cap.items)));
        }
        Ok(())
    }

    /// Counts one more item of `bytes` under `cap`; why not when it would
    /// go past it, as `h7/context_turn_cap`'s message. A refused item is
    /// not counted.
    pub fn admit(&mut self, bytes: usize, cap: PullCap) -> Result<(), String> {
        self.room(cap)?;
        let total = self.bytes.saturating_add(bytes);
        if total > cap.bytes {
            let what = format!("{} KB", total.div_ceil(1024));
            return Err(cap_message(
                &what,
                u64::try_from(cap.bytes / 1024).unwrap_or(u64::MAX),
            ));
        }
        self.items += 1;
        self.bytes = total;
        Ok(())
    }
}

/// `h7/context_turn_cap`'s message (`context.toml`).
fn cap_message(what: &str, max: u64) -> String {
    format!("this turn has fetched {what} (the limit is {max})")
}

/// H7's context tools ask whether the turn may fetch one more item,
/// before the provider fetches it (plugin API v3 23.3). The thread
/// answers `Accepted`, or `Failed` with `h7/context_turn_cap`. Nothing is
/// counted: two fetches at once may both have room, and the later
/// [`PullContext`] is still refused past the cap. Not a
/// [`crate::msg::ThreadMsg`]: the server admits it only from its MCP
/// endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PullRoom;

/// H7's context tools fetched an item for the agent (plugin API v3 23.3).
/// The thread answers `Accepted` and logs it, or `Failed` with
/// `h7/context_turn_cap` when the turn has fetched enough: then the agent
/// does not get the text. Not a [`crate::msg::ThreadMsg`]: the server
/// admits it only from its MCP endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullContext {
    /// The source's id, `<plugin>.<name>`.
    pub source: String,
    /// The plugin that provides it.
    pub plugin: String,
    pub id: String,
    pub kind: String,
    pub title: String,
    pub text: String,
    pub truncated: bool,
}

impl ThreadActor {
    /// The turn's cap, with `context/max_per_turn` as the catalog has it
    /// for this thread now.
    async fn pull_cap(&self) -> PullCap {
        PullCap::items(self.deps.follower.max_per_turn(&self.me).await)
    }

    /// A [`PullRoom`]: whether the turn may fetch one more item.
    pub(crate) async fn pull_room(&self) -> ThreadReply {
        if self.state.created.is_none() {
            let e = ThreadError::NotCreated {
                addr: self.me.clone(),
            };
            return ThreadReply::failed(&e);
        }
        match self.pulled.room(self.pull_cap().await) {
            Ok(()) => ThreadReply::Accepted,
            Err(message) => ThreadReply::Failed {
                code: codes::CONTEXT_TURN_CAP.as_str(),
                message,
            },
        }
    }

    /// A [`PullContext`]: counted against the turn's cap, then logged with
    /// the plugin taint.
    pub(crate) async fn pull_context(
        &mut self,
        ctx: &Ctx,
        pull: PullContext,
    ) -> Result<ThreadReply, ActorFault> {
        if self.state.created.is_none() {
            let e = ThreadError::NotCreated {
                addr: self.me.clone(),
            };
            return Ok(ThreadReply::failed(&e));
        }
        let cap = self.pull_cap().await;
        if let Err(message) = self.pulled.admit(pull.text.len(), cap) {
            return Ok(ThreadReply::Failed {
                code: codes::CONTEXT_TURN_CAP.as_str(),
                message,
            });
        }
        let ev = pb::thread::ContextPulledEvent {
            source: pull.source,
            plugin: pull.plugin,
            id: pull.id,
            kind: pull.kind,
            title: pull.title,
            text: pull.text,
            truncated: pull.truncated,
        };
        self.append_tainted(ctx, tk::CONTEXT_PULLED, ev.encode_to_vec(), taint::PLUGIN)
            .await?;
        Ok(ThreadReply::Accepted)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn a_turn_fetches_at_most_its_items() {
        let cap = PullCap::items(2);
        let mut pulled = Pulled::default();
        assert_eq!(pulled.admit(10, cap), Ok(()));
        assert_eq!(pulled.room(cap), Ok(()));
        assert_eq!(pulled.admit(10, cap), Ok(()));
        let room = pulled.room(cap).unwrap_err();
        assert_eq!(room, "this turn has fetched 2 items (the limit is 2)");
        let why = pulled.admit(10, cap).unwrap_err();
        assert_eq!(why, "this turn has fetched 2 items (the limit is 2)");
        assert_eq!(
            pulled,
            Pulled {
                items: 2,
                bytes: 20
            }
        );
    }

    #[test]
    fn a_turn_fetches_at_most_256_kb() {
        let cap = PullCap::default();
        let mut pulled = Pulled::default();
        for _ in 0..4 {
            assert_eq!(pulled.admit(64 * 1024, cap), Ok(()));
        }
        let why = pulled.admit(1, cap).unwrap_err();
        assert_eq!(why, "this turn has fetched 257 KB (the limit is 256)");
        assert_eq!(pulled.items, 4, "a refused item is not counted");
    }
}
