//! One 0.5 thread as the entries of a new 0.6 thread log. Every payload is
//! made by the encoder the live server uses: `encode_created` for the first
//! entry, the schema codec for backend records, the schema's events for
//! rules and pins. Nothing derived is written: the thread actor, the index
//! and the state tree fold these entries as they fold a live log.

use std::path::{Path, PathBuf};

use bytes::Bytes;
use h7_backend_contract::{EventBody, Level};
use h7_backend_runtime::codec::EntryCodec;
use h7_backend_runtime::mirror::{RecordBody, entry_kind, kinds};
use h7_backend_services::SchemaCodec;
use h7_identity::Limits;
use h7_kernel::Address;
use h7_services_api::pb::thread as t;
use h7_store::import::ImportEntry;
use h7_threads::approval::gate::RuleScope;
use h7_threads::approval::rules::Rule;
use h7_threads::kinds::thread as tk;
use h7_threads::msg::{CreateThread, ThreadKind};
use h7_threads::state::encode_created;
use prost::Message;
use serde_json::Value;

use super::old::{OldChat, OldThread, read_snapshot};
use super::{ImportError, codes};

/// The most bytes of text one imported entry carries; longer text is cut
/// (the backup, or the agent's own file, keeps the whole).
pub const TEXT_MAX: usize = 32 * 1024;

/// The 0.6 log kind of a pin (the schema's `thread.pinned` event).
pub const PINNED: &str = "thread.pinned";

/// A title when the 0.5 thread had none and said nothing yet.
pub const NO_TITLE: &str = "Imported chat";

/// The longest title made from a first message.
const TITLE_CHARS: usize = 80;

/// The 0.5 mode only a plugin could start a thread in: not carried.
const BYPASS: &str = "bypassPermissions";

/// What one thread's import needs besides the thread.
pub struct Ctx<'a> {
    /// The backup folder (transcript snapshots are in it).
    pub backup: &'a Path,
    /// The agent CLI's own folder for chats only it stores, if known.
    pub claude_dir: Option<&'a Path>,
    /// The limits of a new top-level thread on this node.
    pub limits: &'a Limits,
    /// The time used when the 0.5 data gives none (Unix ms).
    pub now_ms: u64,
}

/// A thread built for import, and what could not be carried.
pub struct Built {
    pub entries: Vec<ImportEntry>,
    /// Session rules 0.6 does not keep (dropped, counted).
    pub rules_dropped: usize,
}

/// `text` cut to at most [`TEXT_MAX`] bytes on a char boundary, saying so.
pub fn cut(text: &str) -> String {
    if text.len() <= TEXT_MAX {
        return text.to_string();
    }
    let mut end = TEXT_MAX;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n[cut: {} bytes]", &text[..end], text.len())
}

/// A tool input as it is, or its text cut when it is too long.
fn cut_value(v: Value) -> Value {
    let text = v.to_string();
    if text.len() <= TEXT_MAX {
        v
    } else {
        Value::String(cut(&text))
    }
}

/// One line: whitespace runs become one space, at most `max` chars.
fn one_line(text: &str, max: usize) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    joined.chars().take(max).collect()
}

/// A rule as `thread.rule_added` writes it (the thread actor's
/// `rule_spec`): a file rule of the session's folder names that folder.
pub fn rule_spec(rule: &Rule, cwd: &Path) -> String {
    match rule {
        Rule::Tool(tool) => tool.clone(),
        Rule::Command { tool, words } => format!("{tool}({})", words.join(" ")),
        Rule::Files { tool, dir } if dir.as_os_str().is_empty() => {
            format!("{tool}({})", cwd.display())
        }
        Rule::Files { tool, dir } => format!("{tool}({})", dir.display()),
        Rule::Host { tool, host } => format!("{tool}({host})"),
    }
}

/// A transcript item: a backend record body and its time, if known.
pub(crate) type Item = (Option<u64>, RecordBody);

/// The 0.5 events of a transcript snapshot that 0.6 shows. Live state of a
/// session that is over (status, deltas, turn ends, open approvals) and
/// subagent detail are skipped.
pub fn snapshot_items(events: Vec<Value>) -> Vec<Item> {
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let mut out = Vec::new();
    for v in events {
        let body = match v.get("kind").and_then(Value::as_str) {
            Some("user") => RecordBody::UserMessage {
                text: cut(&text(&v, "text")),
                images: 0,
            },
            Some("text") => RecordBody::Event(EventBody::Text {
                text: cut(&text(&v, "text")),
            }),
            Some("thinking") => RecordBody::Event(EventBody::Thinking {
                text: cut(&text(&v, "text")),
            }),
            Some("tool_call") => RecordBody::Event(EventBody::ToolCall {
                id: text(&v, "id"),
                name: text(&v, "name"),
                input: cut_value(v.get("input").cloned().unwrap_or(Value::Null)),
            }),
            Some("tool_result") => RecordBody::Event(EventBody::ToolResult {
                id: text(&v, "id"),
                output: cut(&text(&v, "output")),
                is_error: v.get("is_error").and_then(Value::as_bool).unwrap_or(false),
            }),
            // A 0.5 notice had no code; only an info one is carried as
            // itself, warnings and errors under the import's own code.
            Some("notice") => {
                let level = match v.get("level").and_then(Value::as_str) {
                    Some("warn") => Level::Warn,
                    Some("error") => Level::Error,
                    _ => Level::Info,
                };
                let code = (level != Level::Info).then(|| codes::NOTICE.to_string());
                RecordBody::Event(EventBody::Notice {
                    level,
                    code,
                    text: cut(&text(&v, "text")),
                    cause: None,
                    next: None,
                })
            }
            _ => continue,
        };
        out.push((None, body));
    }
    out
}

/// A chat the agent CLI stores itself, read with the backend's own reader.
pub(crate) fn cli_items(
    claude_dir: &Path,
    chat_id: &str,
) -> Result<Option<Vec<Item>>, ImportError> {
    use h7_backend_claude::history::{Entry, find_chat, load_timed_transcript};
    let Some(found) = find_chat(claude_dir, chat_id) else {
        return Ok(None);
    };
    let entries = load_timed_transcript(&found.path).map_err(ImportError::ChatFile)?;
    let items = entries
        .into_iter()
        .map(|(at, e)| {
            let body = match e {
                Entry::User(text) => RecordBody::UserMessage {
                    text: cut(&text),
                    images: 0,
                },
                Entry::Text(text) => RecordBody::Event(EventBody::Text { text: cut(&text) }),
                Entry::ToolCall { id, name, input } => RecordBody::Event(EventBody::ToolCall {
                    id,
                    name,
                    input: cut_value(input),
                }),
                Entry::ToolResult {
                    id,
                    output,
                    is_error,
                } => RecordBody::Event(EventBody::ToolResult {
                    id,
                    output: cut(&output),
                    is_error,
                }),
                Entry::Compacted => RecordBody::Event(EventBody::Compacted {
                    pre_tokens: 0,
                    post_tokens: 0,
                }),
                Entry::TaskEnded {
                    task_id,
                    tool_use_id,
                    status,
                    summary,
                } => RecordBody::Event(EventBody::TaskEnded {
                    task_id,
                    tool_use_id,
                    status,
                    summary: cut(&summary),
                }),
            };
            (at, body)
        })
        .collect();
    Ok(Some(items))
}

fn notice(code: &str, text: String, next: &str) -> RecordBody {
    RecordBody::Event(EventBody::Notice {
        level: Level::Warn,
        code: Some(code.to_string()),
        text,
        cause: None,
        next: Some(next.to_string()),
    })
}

/// The record kind a body is stored under.
fn record_kind(body: &RecordBody) -> Option<&'static str> {
    Some(match body {
        RecordBody::Event(e) => entry_kind(e)?,
        RecordBody::AgentStarted { .. } => kinds::AGENT_STARTED,
        RecordBody::AgentReopened { .. } => kinds::AGENT_REOPENED,
        RecordBody::AgentEnded { .. } => kinds::AGENT_ENDED,
        RecordBody::UserMessage { .. } => kinds::USER_MESSAGE,
        RecordBody::Approval { .. } => kinds::APPROVAL,
        RecordBody::Answer { .. } => kinds::ANSWER,
        RecordBody::SummaryTurn => kinds::TURN_STARTED,
    })
}

/// Appends entries with times that never go back.
struct Writer {
    me: Address,
    /// The thread's folder: tool calls show their paths relative to it.
    cwd: PathBuf,
    at: u64,
    out: Vec<ImportEntry>,
}

impl Writer {
    fn push(&mut self, at: Option<u64>, kind: String, payload: Vec<u8>) {
        self.at = at.map_or(self.at, |t| t.max(self.at));
        self.out.push(ImportEntry {
            time_ms: self.at,
            actor: self.me.clone(),
            kind,
            cause: None,
            taint: 0,
            payload: Bytes::from(payload),
        });
    }

    fn record(&mut self, at: Option<u64>, body: &RecordBody) -> Result<(), ImportError> {
        let codec = SchemaCodec::new();
        let kind = record_kind(body).ok_or(ImportError::LiveOnly)?;
        let payload = codec.encode_in(kind, body, &self.cwd)?;
        self.push(at, codec.kind(kind), payload.to_vec());
        Ok(())
    }
}

/// The title a 0.5 thread is listed with: its `chats.json` name, else its
/// own title, else its first message, else [`NO_TITLE`].
fn title_of(old: &OldThread, chat: Option<&OldChat>, items: &[Item]) -> String {
    let named = chat.and_then(|c| c.name.clone());
    let first = items.iter().find_map(|(_, b)| match b {
        RecordBody::UserMessage { text, .. } => Some(one_line(text, TITLE_CHARS)),
        _ => None,
    });
    [named, old.title.clone(), first]
        .into_iter()
        .flatten()
        .map(|t| one_line(&t, 200))
        .find(|t| !t.is_empty())
        .unwrap_or_else(|| NO_TITLE.to_string())
}

/// The entries of the 0.6 log for `old`, at address `me`. An `Err` means
/// the thread cannot be imported at all (a record that cannot be encoded).
pub fn build(
    me: &Address,
    old: &OldThread,
    chat: Option<&OldChat>,
    ctx: &Ctx<'_>,
) -> Result<Built, ImportError> {
    // The transcript: H7's own snapshot (Codex threads, and threads that
    // changed agent), else the CLI's own file.
    let mut problems: Vec<ImportError> = Vec::new();
    let mut items: Vec<Item> = Vec::new();
    if let Some(name) = &old.transcript_file {
        match read_snapshot(ctx.backup, name) {
            Ok(events) => items = snapshot_items(events),
            Err(why) => problems.push(why),
        }
    } else if !old.inline_transcript.is_empty() {
        items = snapshot_items(old.inline_transcript.clone());
    } else if !old.chat_id.is_empty()
        && old.backend == "claude" // h7-lint: allow(agent-name) the one CLI whose chats only it stores
        && let Some(dir) = ctx.claude_dir
    {
        match cli_items(dir, &old.chat_id) {
            Ok(Some(found)) => items = found,
            Ok(None) => problems.push(ImportError::ChatMissing {
                chat: old.chat_id.clone(),
            }),
            Err(why) => problems.push(why),
        }
    }

    write(me, old, chat, &items, problems, ctx)
}

/// The entries of the log for `old`, whose conversation is `items`;
/// `problems`: why some of it is missing.
pub(crate) fn write(
    me: &Address,
    old: &OldThread,
    chat: Option<&OldChat>,
    items: &[Item],
    problems: Vec<ImportError>,
    ctx: &Ctx<'_>,
) -> Result<Built, ImportError> {
    let first_at = items.iter().find_map(|(at, _)| *at);
    let start = [first_at, old.since_ms]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(ctx.now_ms);
    let mut w = Writer {
        me: me.clone(),
        cwd: old.cwd.clone(),
        at: start,
        out: Vec::new(),
    };

    let mode = old.mode.clone().filter(|m| m != BYPASS);
    let created = CreateThread {
        kind: ThreadKind::Thread,
        title: title_of(old, chat, items),
        backend: old.backend.clone(),
        model: old.model.clone(),
        mode: mode.clone(),
        cwd: old.cwd.clone(),
        background: old.background.is_some(),
        mirrored: false,
        chain: vec![ctx.limits.clone()],
        seen: Vec::new(),
    };
    let payload = encode_created(&created, me, None)?;
    w.push(None, tk::CREATED.to_string(), payload);

    if chat.is_some_and(|c| c.pinned) {
        w.push(
            None,
            PINNED.to_string(),
            t::PinnedEvent { pinned: true }.encode_to_vec(),
        );
    }

    let mut rules_dropped = 0;
    for value in &old.rules {
        match serde_json::from_value::<Rule>(value.clone()) {
            Ok(rule) if rule.is_valid() => {
                let ev = t::RuleAddedEvent {
                    scope: RuleScope::Session.name().into(),
                    rule: rule_spec(&rule, &old.cwd),
                };
                w.push(None, tk::RULE_ADDED.to_string(), ev.encode_to_vec());
            }
            _ => rules_dropped += 1,
        }
    }

    for (at, body) in items {
        w.record(*at, body)?;
    }

    for why in problems {
        let text =
            format!("The H7 0.5 record of this thread's conversation could not be read: {why}.");
        w.record(
            None,
            &notice(codes::TRANSCRIPT, text, codes::TRANSCRIPT_NEXT),
        )?;
    }
    if old.interrupted {
        let text = "The last turn of this thread was cut short when H7 0.5 stopped.".to_string();
        w.record(
            None,
            &notice(codes::INTERRUPTED, text, codes::INTERRUPTED_NEXT),
        )?;
    }
    if let Some(warning) = old.warning.as_deref().filter(|s| !s.is_empty()) {
        w.record(
            None,
            &notice(codes::NOTICE, cut(warning), codes::NOTICE_NEXT),
        )?;
    }
    if old.chat_id.is_empty()
        && let Some(fork) = &old.fork
    {
        let text = format!(
            "This fork of chat {} had not started in H7 0.5: your first message starts a new chat.",
            fork.of
        );
        w.record(None, &notice(codes::NOTICE, text, codes::NOTICE_NEXT))?;
    }
    if !old.queued.is_empty() {
        let mut text = format!(
            "{} message(s) waited to be sent when H7 0.5 stopped; they were not sent:",
            old.queued.len()
        );
        for q in &old.queued {
            let images = if q.images.is_empty() {
                String::new()
            } else {
                format!(" [{} image(s)]", q.images.len())
            };
            text.push_str(&format!("\n- {}{images}", q.text));
        }
        w.record(None, &notice(codes::QUEUED, cut(&text), codes::QUEUED_NEXT))?;
    }

    // Last: the chat the thread resumes, so its first message continues it.
    if !old.chat_id.is_empty() {
        let started = RecordBody::Event(EventBody::Started {
            session_id: old.chat_id.clone(),
            model: old.model.clone().unwrap_or_default(),
            cwd: old.cwd.to_string_lossy().into_owned(),
            mode: mode.unwrap_or_default(),
            tools: Vec::new(),
            mcp_servers: Vec::new(),
            slash_commands: Vec::new(),
            resumed: None,
        });
        w.record(None, &started)?;
    }

    Ok(Built {
        entries: w.out,
        rules_dropped,
    })
}

/// The 0.6 thread id of a 0.5 thread: `v05-` and its 0.5 id when that is a
/// valid address segment, else `v05-h-` and a hash of its backend, chat
/// and folder (the same on every run, so a re-run finds it).
pub fn thread_id(node: &Address, old: &OldThread) -> String {
    let own = old
        .id
        .as_deref()
        .map(|id| format!("{}{id}", super::ID_PREFIX))
        .filter(|id| node.child("thread", id).is_ok());
    own.unwrap_or_else(|| {
        let cwd = old.cwd.to_string_lossy();
        let fork = old.fork.as_ref().map_or("", |f| f.of.as_str());
        let mut h = blake3::Hasher::new();
        for part in [
            old.backend.as_bytes(),
            old.chat_id.as_bytes(),
            cwd.as_bytes(),
            fork.as_bytes(),
        ] {
            h.update(&(part.len() as u64).to_le_bytes());
            h.update(part);
        }
        let hex = h.finalize().to_hex();
        format!("{}h-{}", super::ID_PREFIX, &hex.as_str()[..32])
    })
}
