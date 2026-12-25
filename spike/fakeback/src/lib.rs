//! A fake backend for the spike: replays recorded Claude CLI output
//! through h7-claude's real parser and appends what it means to a thread
//! log.
//!
//! Payloads are JSON (a spike deviation: the spec wants Protobuf) so the
//! gateway can read them without a schema. Every payload has `"agent"`:
//! null for the main agent, else the id of the subagent it belongs to.
//! Subagent lifecycles and their own events go into the parent thread's
//! one log (another spike choice: the spec wants a child thread each).

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use h7_claude::{Event, Parser};
use serde_json::{Value, json};
use spike_core::{Address, LogStore};
use tokio::time::Instant;

/// The nominal time between two fixture lines at speed 1 (fixtures carry
/// no timestamps).
pub const LINE_GAP: Duration = Duration::from_millis(20);

/// The most of a tool's output a `tool_result` entry keeps.
const MAX_OUTPUT: usize = 4096;

/// The most of a foreground subagent's answer its `subagent_end` keeps.
const MAX_RESULT: usize = 200;

/// Tool calls that start a subagent (h7-core's `agents.rs` rules).
const TASK_TOOLS: [&str; 2] = ["Task", "Agent"];

/// The `parent_tool_use_id` prefix of a forked skill's messages.
const FORKED_SKILL: &str = "forked-command-";

/// What one replay wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplayStats {
    /// Log entries appended.
    pub events: usize,
    /// `subagent_start` entries among them.
    pub subagents: usize,
}

/// Replays `fixture` into `thread`'s log in `store`, pacing lines at
/// `LINE_GAP / speed` from the first line (`f64::INFINITY`: no pacing).
/// NaN, zero, a negative speed or one so small the gap overflows is an
/// error. Line `i` is due `i` gaps after the start, so timer overshoot
/// does not add up over a long fixture.
pub async fn replay(
    fixture: &Path,
    thread: &Address,
    store: &dyn LogStore,
    speed: f64,
) -> anyhow::Result<ReplayStats> {
    anyhow::ensure!(speed > 0.0, "speed must be above zero, not {speed}");
    let gap = if speed.is_finite() {
        Some(
            Duration::try_from_secs_f64(LINE_GAP.as_secs_f64() / speed)
                .map_err(|_| anyhow::anyhow!("speed {speed} makes the line gap overflow"))?,
        )
    } else {
        None
    };
    let path = fixture.to_owned();
    let bytes = tokio::task::spawn_blocking(move || std::fs::read(path)).await??;
    let mut parser = Parser::new();
    let mut log = Log {
        thread,
        store,
        stats: ReplayStats {
            events: 0,
            subagents: 0,
        },
    };
    let mut agents = Agents::default();
    let mut turn = Turn::default();
    let start = Instant::now();
    let lines = bytes
        .split(|b| *b == b'\n')
        .filter(|line| !line.iter().all(u8::is_ascii_whitespace));
    for (index, line) in lines.enumerate() {
        if let Some(gap) = gap.filter(|g| !g.is_zero() && index > 0) {
            let due = u32::try_from(index)
                .ok()
                .and_then(|i| gap.checked_mul(i))
                .and_then(|d| start.checked_add(d))
                .ok_or_else(|| anyhow::anyhow!("pacing overflows at line {index}"))?;
            if due > Instant::now() {
                tokio::time::sleep_until(due).await;
            }
        }
        // As the stdout reader does with invalid UTF-8.
        let events = parser.line(&String::from_utf8_lossy(line));
        // No CLI is waiting for answers to control requests.
        drop(parser.take_replies());
        for event in events {
            map(event, &mut log, &mut agents, &mut turn).await?;
        }
    }
    Ok(log.stats)
}

/// Appends to one thread's log and counts what it wrote.
struct Log<'a> {
    thread: &'a Address,
    store: &'a dyn LogStore,
    stats: ReplayStats,
}

impl Log<'_> {
    async fn append(&mut self, kind: &str, payload: Value) -> anyhow::Result<()> {
        let bytes = serde_json::to_vec(&payload)?;
        self.store.append(self.thread, kind, &[], bytes).await?;
        self.stats.events += 1;
        if kind == "subagent_start" {
            self.stats.subagents += 1;
        }
        Ok(())
    }

    async fn flush(&self) -> anyhow::Result<()> {
        self.store.flush(self.thread).await
    }
}

/// The open turn, if any.
#[derive(Default)]
struct Turn {
    open: bool,
    number: u64,
    /// The main agent reported its own tokens this turn.
    main_tokens: bool,
}

/// One open subagent.
struct Sub {
    parent: Option<String>,
    /// Runs outside turns: a background Task, or an agent first seen
    /// between turns. A turn's end never ends it.
    background: bool,
    /// A forked skill or a subagent seen only through its messages: no
    /// tool result ends it, the turn's end does.
    ends_with_turn: bool,
}

#[derive(Default)]
struct Agents {
    open: HashMap<String, Sub>,
    /// Every agent ever started, open or not.
    seen: HashSet<String>,
}

impl Agents {
    /// Starts `id` implicitly when messages name it before any start.
    /// One first seen inside a turn ends with it; one first seen between
    /// turns runs in the background until a task notification ends it.
    async fn ensure(&mut self, id: &str, in_turn: bool, log: &mut Log<'_>) -> anyhow::Result<()> {
        if !self.seen.insert(id.to_owned()) {
            return Ok(());
        }
        let kind = if id.starts_with(FORKED_SKILL) {
            "forked_skill"
        } else {
            "unknown"
        };
        self.open.insert(
            id.to_owned(),
            Sub {
                parent: None,
                background: !in_turn,
                ends_with_turn: in_turn,
            },
        );
        log.append(
            "subagent_start",
            json!({"id": id, "parent": null, "implicit": true, "kind": kind}),
        )
        .await
    }

    /// Whether `id` or an agent it runs under is a background one (its
    /// foreground children outlive the turn too).
    fn in_background(&self, id: &str) -> bool {
        let mut at = Some(id);
        // Bounded: parents form a tree, but never loop on bad input.
        for _ in 0..=self.open.len() {
            let Some(sub) = at.and_then(|id| self.open.get(id)) else {
                return false;
            };
            if sub.background {
                return true;
            }
            at = sub.parent.as_deref();
        }
        false
    }
}

/// Whether `event`, seen with no turn open, starts one.
fn opens_turn(event: &Event) -> bool {
    matches!(
        event,
        Event::UserMessage { .. }
            | Event::TextDelta { .. }
            | Event::ThinkingDelta { .. }
            | Event::ThinkingStarted
            | Event::Thinking { .. }
            | Event::Usage { .. }
            | Event::ToolOutput { .. }
            | Event::Text { .. }
            | Event::ToolCall { .. }
            | Event::ToolResult { .. }
            | Event::TurnEnded { .. }
    )
}

/// Logs one parsed event (and what it implies for subagents).
async fn map(
    event: Event,
    log: &mut Log<'_>,
    agents: &mut Agents,
    turn: &mut Turn,
) -> anyhow::Result<()> {
    if !turn.open && opens_turn(&event) {
        turn.open = true;
        turn.number += 1;
        turn.main_tokens = false;
        // Fixtures rarely echo the user's line: open the turn with a
        // synthetic send so the turn's `running` shows.
        if !matches!(event, Event::UserMessage { .. }) {
            log.append(
                "send",
                json!({"text": format!("fixture turn {}", turn.number), "synthetic": true, "agent": null}),
            )
            .await?;
        }
    }
    match event {
        Event::UserMessage { text, .. } => {
            log.append(
                "send",
                json!({"text": text, "synthetic": false, "agent": null}),
            )
            .await
        }
        Event::TurnEnded {
            usage,
            context_tokens,
            cost_usd,
            duration_ms,
            is_error,
            ..
        } => {
            if !turn.main_tokens
                && let Some(n) = usage["output_tokens"].as_u64()
            {
                log.append(
                    "tokens",
                    json!({"tokens": n, "n": n, "agent": null, "source": "turn"}),
                )
                .await?;
            }
            // Forked skills and implicit agents end with the turn. A
            // foreground Task still open lost its turn (an error or a
            // stop): it is not left running in the tree.
            let mut ending: Vec<(String, &str)> = agents
                .open
                .iter()
                .filter(|(id, _)| !agents.in_background(id))
                .map(|(id, sub)| {
                    let status = match (sub.ends_with_turn, is_error) {
                        (true, _) => "completed",
                        (false, true) => "failed",
                        (false, false) => "interrupted",
                    };
                    (id.clone(), status)
                })
                .collect();
            ending.sort();
            for (id, status) in ending {
                let sub = agents.open.remove(&id);
                let parent = sub.and_then(|s| s.parent);
                log.append(
                    "subagent_end",
                    json!({"id": id, "status": status, "result": "", "agent": parent}),
                )
                .await?;
            }
            log.append(
                "turn_end",
                json!({
                    "cost_usd": cost_usd,
                    "duration_ms": duration_ms,
                    "is_error": is_error,
                    "context_tokens": context_tokens,
                    "agent": null,
                }),
            )
            .await?;
            log.flush().await?;
            turn.open = false;
            Ok(())
        }
        Event::TaskEnded {
            tool_use_id: Some(id),
            status,
            summary,
            ..
        } => match agents.open.remove(&id) {
            Some(sub) => {
                log.append(
                    "subagent_end",
                    json!({"id": id, "status": status, "result": summary, "agent": sub.parent}),
                )
                .await
            }
            None => Ok(()),
        },
        Event::Nested { parent, event } => {
            agents.ensure(&parent, turn.open, log).await?;
            agent_event(*event, Some(&parent), log, agents, turn).await
        }
        event => agent_event(event, None, log, agents, turn).await,
    }
}

/// Logs an event of the main agent (`agent` None) or of a subagent.
async fn agent_event(
    event: Event,
    agent: Option<&str>,
    log: &mut Log<'_>,
    agents: &mut Agents,
    turn: &mut Turn,
) -> anyhow::Result<()> {
    match event {
        Event::Usage { output_tokens } => {
            if agent.is_none() {
                turn.main_tokens = true;
            }
            log.append(
                "tokens",
                json!({"tokens": output_tokens, "n": output_tokens, "agent": agent}),
            )
            .await
        }
        Event::ToolCall { id, name, input } => {
            let task = TASK_TOOLS.contains(&name.as_str());
            log.append(
                "tool_call",
                json!({"id": id, "name": name, "input": input, "agent": agent}),
            )
            .await?;
            let background = input["run_in_background"].as_bool().unwrap_or(false);
            if task && !agents.seen.insert(id.clone()) {
                // Started already: implicitly by its messages, or by the
                // same block repeated in a split message. The call says
                // what it really is; no second start.
                if let Some(sub) = agents.open.get_mut(&id) {
                    sub.parent = agent.map(str::to_owned);
                    sub.background = background;
                    sub.ends_with_turn = false;
                }
            } else if task {
                agents.open.insert(
                    id.clone(),
                    Sub {
                        parent: agent.map(str::to_owned),
                        background,
                        ends_with_turn: false,
                    },
                );
                log.append(
                    "subagent_start",
                    json!({
                        "id": id,
                        "parent": agent,
                        "description": input["description"],
                        "subagent_type": input["subagent_type"],
                        "background": background,
                    }),
                )
                .await?;
            }
            // Durable before the tool runs (spec 6).
            log.flush().await
        }
        Event::ToolResult {
            id,
            output,
            is_error,
        } => {
            log.append(
                "tool_result",
                json!({"id": id, "is_error": is_error, "output": cut(&output, MAX_OUTPUT), "agent": agent}),
            )
            .await?;
            // A background agent's call answers with the launch notice at
            // once; its task notification ends it.
            let ends = matches!(agents.open.get(&id), Some(sub) if !sub.background);
            if ends && let Some(sub) = agents.open.remove(&id) {
                let status = if is_error { "failed" } else { "completed" };
                let result = output
                    .lines()
                    .map(str::trim)
                    .find(|line| !line.is_empty())
                    .map(|line| cut(line, MAX_RESULT))
                    .unwrap_or_default();
                log.append(
                    "subagent_end",
                    json!({"id": id, "status": status, "result": result, "agent": sub.parent}),
                )
                .await?;
            }
            Ok(())
        }
        // Text, thinking, approvals, limits, notices and the rest are not
        // logged in the spike (Plan 1 adds them).
        _ => Ok(()),
    }
}

/// `text` cut to at most `max` bytes, on a char boundary.
fn cut(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}
