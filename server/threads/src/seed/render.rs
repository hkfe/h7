//! From log entries to a seed (routes spec 7.3, 7.4): entries grouped in
//! turns, what each entry becomes, and the fill order.
//!
//! Fill order for a full seed:
//! 1. the whole history uncut, oldest first, when it fits;
//! 2. else the summary first, if there is one;
//! 3. then whole turns with the item caps, newest first, until the next
//!    would not fit; the newest turn always goes;
//! 4. the chosen turns go oldest first, after the summary.
//!
//! A delta seed follows the same rule with no summary.

use h7_backend_contract::{ToolKind, ToolView};
use serde_json::Value;

use super::budget::{self, Caps, IMAGE_TOKENS, Split, cut, estimate_text};
use super::{Body, Entry, Image, Plan, Route, Seed, Summary, Target, frame};
use h7_backend_runtime::handoff::without_frame;
use h7_services_api::pb;

/// The most images one seed attaches.
pub const MAX_IMAGES: usize = 8;
/// The most image bytes one seed attaches.
pub const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;

/// Keys of a tool input that carry the change itself, not only a path:
/// Claude's `Edit` and `Write`, Codex's patch, ACP's diff.
const CHANGE_KEYS: [&str; 10] = [
    "old_string",
    "new_string",
    "content",
    "edits",
    "new_source",
    "diff",
    "patch",
    "unified_diff",
    "oldText",
    "newText",
];

/// Keys of a tool input that name the file it changes.
const PATH_KEYS: [&str; 3] = ["file_path", "notebook_path", "path"];

/// What to build a seed from.
pub struct Input<'a> {
    /// The thread's log, from its start, oldest first.
    pub entries: &'a [Entry],
    pub target: &'a Target,
    /// A delta seed of every entry after this seq; unset for a full seed.
    pub since: Option<u64>,
    /// The summary to put first when the history does not fit (a full
    /// seed only).
    pub summary: Option<&'a Summary>,
    /// A route's catalog label: `Codex, GPT-6.3`.
    pub label: &'a dyn Fn(&Route) -> String,
}

/// One item of a turn, in log order.
#[derive(Clone, Debug)]
enum Item {
    Agent(String),
    Tool(Box<Tool>),
    /// A result whose call is not in this turn.
    Result {
        ok: bool,
        output: String,
    },
    /// A file change no call of this turn matches. `diff` is unset when
    /// the file's text is not known.
    Diff {
        path: String,
        diff: Option<String>,
    },
}

#[derive(Clone, Debug)]
struct Tool {
    id: String,
    name: String,
    input_json: String,
    view: ToolView,
    result: Option<(bool, String)>,
    /// The file changes as `(path, diff)`, when the input carries only
    /// the paths.
    diffs: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default)]
struct Turn {
    /// From 1; 0 for a summary turn, which is left out.
    n: u32,
    summary: bool,
    started: bool,
    route: Option<Route>,
    origin: Option<Route>,
    /// The seqs of the entries it holds (in a delta, those after `since`).
    first_seq: u64,
    last_seq: u64,
    user: Option<String>,
    images: Vec<Image>,
    items: Vec<Item>,
}

impl Turn {
    fn has_content(&self) -> bool {
        self.user.is_some() || !self.images.is_empty() || !self.items.is_empty()
    }

    fn touch(&mut self, seq: u64) {
        if self.first_seq == 0 || seq < self.first_seq {
            self.first_seq = seq;
        }
        self.last_seq = self.last_seq.max(seq);
    }
}

/// The turns of `entries`, numbered from the first; in a delta, only
/// what came after `since`. Summary turns and turns with nothing to send
/// are dropped.
fn turns(entries: &[Entry], since: Option<u64>) -> Vec<Turn> {
    let keep = |seq: u64| since.is_none_or(|s| seq > s);
    let mut out: Vec<Turn> = Vec::new();
    let mut images: Vec<(u64, Vec<Image>)> = Vec::new();
    for e in entries {
        let seq = e.seq;
        match &e.body {
            Body::Images(list) => images.push((seq, list.clone())),
            Body::User { text } => {
                let mut turn = Turn::default();
                if keep(seq) {
                    turn.user = Some(without_frame(text).to_owned());
                    turn.touch(seq);
                }
                for (at, list) in images.drain(..) {
                    if keep(at) {
                        turn.images.extend(list);
                        turn.touch(at);
                    }
                }
                out.push(turn);
            }
            Body::TurnStarted { route, summary } => {
                let open = out
                    .last()
                    .is_some_and(|t| !t.started && t.items.is_empty() && !t.summary);
                if !open {
                    out.push(Turn::default());
                }
                if let Some(t) = out.last_mut() {
                    t.started = true;
                    t.summary = *summary;
                    t.route.clone_from(route);
                    if keep(seq) {
                        t.touch(seq);
                    }
                }
            }
            Body::Text { .. }
            | Body::ToolCall { .. }
            | Body::ToolResult { .. }
            | Body::FileDiff { .. } => {
                if out.is_empty() {
                    out.push(Turn::default());
                }
                let Some(turn) = out.last_mut() else {
                    continue;
                };
                if keep(seq) {
                    turn.touch(seq);
                    add(turn, &e.body);
                }
            }
            Body::Thinking | Body::Summary(_) | Body::Other => {}
        }
    }
    let mut n = 0;
    for t in &mut out {
        if !t.summary {
            n += 1;
            t.n = n;
        }
    }
    out.retain(|t| !t.summary && t.has_content());
    out
}

fn add(turn: &mut Turn, body: &Body) {
    match body {
        Body::Text { text, origin } => {
            if turn.origin.is_none() {
                turn.origin.clone_from(origin);
            }
            if !text.is_empty() {
                turn.items.push(Item::Agent(text.clone()));
            }
        }
        Body::ToolCall {
            id,
            name,
            input_json,
            view,
            origin,
        } => {
            if turn.origin.is_none() {
                turn.origin.clone_from(origin);
            }
            turn.items.push(Item::Tool(Box::new(Tool {
                id: id.clone(),
                name: name.clone(),
                input_json: input_json.clone(),
                view: view.clone(),
                result: None,
                diffs: Vec::new(),
            })));
        }
        Body::ToolResult { id, output, ok } => {
            let call = turn.items.iter_mut().rev().find_map(|i| match i {
                Item::Tool(t) if t.id == *id && t.result.is_none() => Some(t),
                _ => None,
            });
            match call {
                Some(t) => t.result = Some((*ok, output.clone())),
                None => turn.items.push(Item::Result {
                    ok: *ok,
                    output: output.clone(),
                }),
            }
        }
        Body::FileDiff { path, .. } => {
            let diff = file_diff(body);
            let call = turn.items.iter_mut().rev().find_map(|i| match i {
                Item::Tool(t) if changes(&t.view) => {
                    let carries = names(t, path)?;
                    Some((t, carries))
                }
                _ => None,
            });
            match call {
                // The input already shows the change: the diff adds nothing.
                Some((_, true)) => {}
                Some((t, false)) => t.diffs.extend(diff.map(|d| (path.clone(), d))),
                None => turn.items.push(Item::Diff {
                    path: path.clone(),
                    diff,
                }),
            }
        }
        _ => {}
    }
}

fn changes(view: &ToolView) -> bool {
    matches!(view.kind, ToolKind::Edit | ToolKind::Create)
}

/// Whether `path` (as a file change names it) is the file `target` (as a
/// tool view shows it, maybe relative to the thread's folder).
fn same_path(path: &str, target: &str) -> bool {
    let norm = |p: &str| p.replace('\\', "/");
    let (path, target) = (norm(path), norm(target));
    !target.is_empty()
        && (path == target
            || path.ends_with(&format!("/{target}"))
            || target.ends_with(&format!("/{path}")))
}

/// Whether a tool input (or one of a patch's changes) holds the change
/// itself (old and new text, the content, a diff), not only the path.
fn carries_change(input: &Value) -> bool {
    CHANGE_KEYS.iter().any(|k| !input[*k].is_null())
}

/// Whether call `t` changes the file `path`: `Some(true)` when its input
/// also carries that change, `Some(false)` when it names only the path,
/// `None` when it is about other files. The paths come from the input,
/// since a view's target may be cut or read `a.rs +1 more`. An input
/// that names no file falls back to the target.
fn names(t: &Tool, path: &str) -> Option<bool> {
    let input = serde_json::from_str::<Value>(&t.input_json).unwrap_or(Value::Null);
    let names_it = |v: &Value| {
        PATH_KEYS
            .iter()
            .any(|k| v[*k].as_str().is_some_and(|p| same_path(path, p)))
    };
    let names_any = |v: &Value| PATH_KEYS.iter().any(|k| v[*k].is_string());
    if names_it(&input) {
        return Some(carries_change(&input));
    }
    let list = input["changes"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if let Some(change) = list.iter().find(|&c| names_it(c)) {
        return Some(carries_change(change));
    }
    let named = names_any(&input) || list.iter().any(names_any);
    (!named && same_path(path, &t.view.target))
        .then(|| carries_change(&input) || list.iter().any(carries_change))
}

/// One side of a file change as text: its looked-up text, empty when
/// there was no file (no hash), `None` when unknown.
fn side<'a>(hash: Option<&[u8]>, text: Option<&'a str>) -> Option<&'a str> {
    text.or(hash.is_none().then_some(""))
}

/// A file change as lines: what went (`-`) and what came (`+`), with the
/// lines both sides share at the start and the end left out. `None` when
/// a side's text is not known: the log's blob hashes are never sent.
fn file_diff(body: &Body) -> Option<String> {
    let Body::FileDiff {
        before,
        after,
        before_text,
        after_text,
        ..
    } = body
    else {
        return None;
    };
    let before = side(before.as_deref(), before_text.as_deref())?;
    let after = side(after.as_deref(), after_text.as_deref())?;
    let old: Vec<&str> = before.lines().collect();
    let new: Vec<&str> = after.lines().collect();
    let start = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let end = old[start..]
        .iter()
        .rev()
        .zip(new[start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let mut out = Vec::new();
    out.extend(old[start..old.len() - end].iter().map(|l| format!("-{l}")));
    out.extend(new[start..new.len() - end].iter().map(|l| format!("+{l}")));
    Some(out.join("\n"))
}

fn kind_word(kind: ToolKind) -> &'static str {
    match kind {
        ToolKind::Run => "run",
        ToolKind::Look => "look",
        ToolKind::Edit => "edit",
        ToolKind::Create => "create",
        ToolKind::Web => "web",
        ToolKind::Agent => "agent",
        ToolKind::Plan => "plan",
        ToolKind::Mcp => "mcp",
        ToolKind::Other => "other",
    }
}

/// `text` cut to `split` when there are caps; whole when there are none.
fn capped(text: &str, caps: Option<Split>) -> String {
    match caps {
        Some(split) => cut(text, split),
        None => text.to_owned(),
    }
}

fn empty_input(input_json: &str) -> bool {
    match serde_json::from_str::<Value>(input_json) {
        Ok(Value::Null) => true,
        Ok(Value::Object(map)) => map.is_empty(),
        Ok(_) => false,
        Err(_) => input_json.trim().is_empty(),
    }
}

/// A tool call's lines (7.4): `[kind] ...`, its input, its result.
fn tool_lines(t: &Tool, caps: Option<&Caps>) -> Vec<String> {
    let mut out = Vec::new();
    let edit = changes(&t.view);
    let input_cap = caps.map(|c| if edit { c.edit_input } else { c.input });
    match t.view.kind {
        ToolKind::Run => {
            let input = serde_json::from_str::<Value>(&t.input_json).unwrap_or(Value::Null);
            let command = input["command"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| t.view.target.clone());
            out.push(format!("[run] {}", capped(&command, input_cap)));
        }
        kind => {
            let what = match kind {
                ToolKind::Edit | ToolKind::Create => t.view.target.clone(),
                ToolKind::Other => t.name.clone(),
                _ => t.view.summary.clone(),
            };
            out.push(
                format!("[{}] {what}", kind_word(kind))
                    .trim_end()
                    .to_owned(),
            );
            match t.diffs.as_slice() {
                [(_, diff)] => out.push(format!("diff:\n{}", capped(diff, input_cap))),
                [] if !empty_input(&t.input_json) => {
                    out.push(format!("input: {}", capped(&t.input_json, input_cap)));
                }
                [] => {}
                // A patch of many files: each diff says its file.
                many => out.extend(
                    many.iter()
                        .map(|(path, diff)| format!("diff: {path}\n{}", capped(diff, input_cap))),
                ),
            }
        }
    }
    if let Some((ok, output)) = &t.result {
        out.push(result_line(*ok, output, caps));
    }
    out
}

/// A tool call as text, uncut, with no result: its lines of 7.4. The
/// session file trial (`seed::file`) writes another backend's calls so.
pub(super) fn call_text(name: &str, input_json: &str, view: &ToolView) -> String {
    let tool = Tool {
        id: String::new(),
        name: name.to_owned(),
        input_json: input_json.to_owned(),
        view: view.clone(),
        result: None,
        diffs: Vec::new(),
    };
    tool_lines(&tool, None).join("\n")
}

/// A tool result as text, uncut: `ok:` or `failed:` and the output.
pub(super) fn result_text(ok: bool, output: &str) -> String {
    result_line(ok, output, None)
}

fn result_line(ok: bool, output: &str, caps: Option<&Caps>) -> String {
    let how = if ok { "ok:" } else { "failed:" };
    if output.is_empty() {
        how.to_owned()
    } else {
        format!("{how} {}", capped(output, caps.map(|c| c.result)))
    }
}

/// The context chips at the start of a logged message, as `(title, body)`,
/// and the person's own text after them (`context::with_context`'s form).
fn chips(text: &str) -> (Vec<(String, String)>, &str) {
    const OPEN: &str = "<context source=\"";
    const CLOSE: &str = "\n</context>\n\n";
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(after) = rest.strip_prefix(OPEN) {
        let Some(title_end) = after.find("\">\n") else {
            break;
        };
        let body_from = &after[title_end + 3..];
        let Some(body_end) = body_from.find(CLOSE) else {
            break;
        };
        let title = unescape(&after[..title_end]);
        let body = unescape_close(&body_from[..body_end]);
        out.push((title, body));
        rest = &body_from[body_end + CLOSE.len()..];
    }
    (out, rest)
}

/// `body` with each `&lt;/context` (any case) back to `</context`, as
/// `context::escape_close` wrote it.
fn unescape_close(body: &str) -> String {
    const TAG: &[u8] = b"&lt;/context";
    let bytes = body.as_bytes();
    let mut out = String::with_capacity(body.len());
    let mut from = 0;
    let mut at = 0;
    while at + TAG.len() <= bytes.len() {
        if bytes[at..at + TAG.len()].eq_ignore_ascii_case(TAG) {
            out.push_str(&body[from..at]);
            out.push('<');
            from = at + "&lt;".len();
            at += TAG.len();
        } else {
            at += 1;
        }
    }
    out.push_str(&body[from..]);
    out
}

fn unescape(text: &str) -> String {
    text.replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

const IMAGE_SENT: &str = "[image: attached]";
const IMAGE_NOT_SENT: &str = "[image: not sent]";

/// A turn's lines. `sent[i]` says whether the turn's image `i` is
/// attached.
fn turn_lines(turn: &Turn, caps: Option<&Caps>, sent: &[bool]) -> String {
    let mut out = Vec::new();
    if let Some(user) = &turn.user {
        let (chips, own) = chips(user);
        out.push(format!("User: {}", capped(own, caps.map(|c| c.user))));
        for (title, body) in chips {
            out.push(format!("Context: {title}"));
            out.push(capped(&body, caps.map(|c| c.chip)));
        }
    }
    for (i, _) in turn.images.iter().enumerate() {
        let attached = sent.get(i).copied().unwrap_or(false);
        out.push(if attached { IMAGE_SENT } else { IMAGE_NOT_SENT }.to_owned());
    }
    for item in &turn.items {
        match item {
            Item::Agent(text) => {
                out.push(format!("Agent: {}", capped(text, caps.map(|c| c.agent))))
            }
            Item::Tool(t) => out.extend(tool_lines(t, caps)),
            Item::Result { ok, output } => out.push(result_line(*ok, output, caps)),
            Item::Diff { path, diff } => {
                let cap = caps.map(|c| c.edit_input);
                out.push(format!("[edit] {path}"));
                if let Some(diff) = diff {
                    out.push(format!("diff:\n{}", capped(diff, cap)));
                }
            }
        }
    }
    out.join("\n")
}

fn turn_block(
    turn: &Turn,
    caps: Option<&Caps>,
    sent: &[bool],
    label: &dyn Fn(&Route) -> String,
) -> String {
    let by = turn.route.as_ref().or(turn.origin.as_ref()).map(label);
    frame::turn(turn.n, by.as_deref(), &turn_lines(turn, caps, sent))
}

/// Tokens a block costs in the seed, with the empty line before it.
fn cost(block: &str) -> u64 {
    (block.len() as u64 + 2).div_ceil(3)
}

/// Tokens a turn's images may cost when the target takes them.
fn image_cost(turn: &Turn, target: &Target) -> u64 {
    if target.images {
        turn.images.len().min(MAX_IMAGES) as u64 * IMAGE_TOKENS
    } else {
        0
    }
}

/// Bytes a turn's `<turn>` tags take, with room for a long label.
const TURN_TAGS: u64 = 96;

fn turn_cost(turn: &Turn, caps: Option<&Caps>, target: &Target) -> u64 {
    // While choosing, every image counts as attached: both markers are as
    // long, and attached ones cost tokens.
    let sent = vec![target.images; turn.images.len()];
    let lines = turn_lines(turn, caps, &sent);
    (lines.len() as u64 + TURN_TAGS).div_ceil(3) + image_cost(turn, target)
}

fn summary_block(
    summary: &Summary,
    all: &[Turn],
    budget: u64,
    label: &dyn Fn(&Route) -> String,
) -> String {
    let covered: Vec<u32> = all
        .iter()
        .filter(|t| t.last_seq <= summary.covers_to_seq)
        .map(|t| t.n)
        .collect();
    let first = covered.iter().copied().min().unwrap_or(1);
    let last = covered.iter().copied().max().unwrap_or(first);
    let by = summary
        .by
        .as_ref()
        .map(label)
        .unwrap_or_else(|| "H7".to_owned());
    // The summary cap is in tokens; three bytes a token, as estimated.
    let max = usize::try_from(budget::summary_cap(budget).saturating_mul(3)).unwrap_or(usize::MAX);
    let text = cut(&summary.text, Split { head: max, tail: 0 });
    frame::summary(first, last, &by, &text)
}

/// Which turns go, and how.
struct Choice {
    /// Everything fits uncut.
    uncut: bool,
    /// Indices into the turns, oldest first.
    sent: Vec<usize>,
}

/// Fills `room` tokens with whole turns from `from` on, capped, newest
/// first. The newest always goes.
fn fill(turns: &[Turn], from: usize, room: u64, caps: &Caps, target: &Target) -> Vec<usize> {
    let mut used = 0;
    let mut sent = Vec::new();
    for i in (from..turns.len()).rev() {
        let c = turn_cost(&turns[i], Some(caps), target);
        if !sent.is_empty() && used + c > room {
            break;
        }
        used += c;
        sent.push(i);
    }
    sent.reverse();
    sent
}

fn uncut_cost(turns: &[Turn], target: &Target) -> u64 {
    turns.iter().map(|t| turn_cost(t, None, target)).sum()
}

fn overhead(delta: bool) -> u64 {
    (frame::overhead(delta) as u64).div_ceil(3)
}

/// The first turn after what `summary` covers.
fn after_summary(turns: &[Turn], summary: &Summary) -> usize {
    turns
        .iter()
        .position(|t| t.last_seq > summary.covers_to_seq)
        .unwrap_or(turns.len())
}

fn choose(
    turns: &[Turn],
    target: &Target,
    summary: Option<(&Summary, u64)>,
    delta: bool,
) -> Choice {
    let budget = target.budget();
    let room = budget.saturating_sub(overhead(delta));
    if uncut_cost(turns, target) <= room {
        return Choice {
            uncut: true,
            sent: (0..turns.len()).collect(),
        };
    }
    let caps = Caps::for_budget(budget);
    let (from, room) = match summary {
        Some((s, size)) => (after_summary(turns, s), room.saturating_sub(size)),
        None => (0, room),
    };
    Choice {
        uncut: false,
        sent: fill(turns, from, room, &caps, target),
    }
}

/// H7's estimate of what `entry` adds to a seed, in tokens: `ceil(bytes /
/// 3)` of what it becomes uncut, 1,600 an image. Left-out kinds count 0.
/// For budgets and `Thread.history_tokens`.
pub fn estimate(entry: &Entry) -> u64 {
    match &entry.body {
        Body::User { text } => estimate_text(&format!("User: {}", without_frame(text))),
        Body::Images(list) => list.len() as u64 * IMAGE_TOKENS,
        Body::Text { text, .. } => estimate_text(&format!("Agent: {text}")),
        Body::ToolCall {
            id,
            name,
            input_json,
            view,
            ..
        } => {
            let tool = Tool {
                id: id.clone(),
                name: name.clone(),
                input_json: input_json.clone(),
                view: view.clone(),
                result: None,
                diffs: Vec::new(),
            };
            estimate_text(&tool_lines(&tool, None).join("\n"))
        }
        Body::ToolResult { output, ok, .. } => estimate_text(&result_line(*ok, output, None)),
        Body::FileDiff { .. } => file_diff(&entry.body).map_or(0, |d| estimate_text(&d)),
        _ => 0,
    }
}

/// Whether a delta seed of every entry after `since` fits `target`
/// uncut (routes spec 7.2 step 1).
pub fn delta_fits(entries: &[Entry], target: &Target, since: u64) -> bool {
    let turns = turns(entries, Some(since));
    uncut_cost(&turns, target) <= target.budget().saturating_sub(overhead(true))
}

/// What a full seed of `entries` to `target` needs (routes spec 7.3,
/// 8.1): it fits; it fits with caps; it fits with the latest of
/// `summaries` first; or it needs a new summary up to a seq, on a turn
/// boundary, so the turns after it fit with caps beside a summary of the
/// most a summary may be.
pub fn plan(entries: &[Entry], target: &Target, summaries: &[Summary]) -> Plan {
    let turns = turns(entries, None);
    let budget = target.budget();
    let room = budget.saturating_sub(overhead(false));
    if uncut_cost(&turns, target) <= room {
        return Plan::Fits;
    }
    let caps = Caps::for_budget(budget);
    let all = fill(&turns, 0, room, &caps, target);
    if all.len() == turns.len() {
        return Plan::Capped;
    }
    let label = |r: &Route| r.backend.clone();
    if let Some(s) = summaries.iter().max_by_key(|s| s.seq) {
        let from = after_summary(&turns, s);
        let size = cost(&summary_block(s, &turns, budget, &label));
        let tail = fill(&turns, from, room.saturating_sub(size), &caps, target);
        if tail.len() == turns.len() - from {
            return Plan::WithSummary(s.seq);
        }
    }
    // Room for the longest summary: its cap, and its tags.
    let size = budget::summary_cap(budget) + 40;
    let kept = fill(&turns, 0, room.saturating_sub(size), &caps, target);
    // A fork's inherited turns are at seq 0, so no seq of its log ends a
    // cut among them: the summary takes all of them. A fork with no turn
    // of its own cannot be cut, and goes capped.
    let own = turns.iter().position(|t| t.first_seq > 0);
    match (kept.first(), own) {
        (Some(&oldest), Some(own)) if oldest > 0 => Plan::NeedsSummary {
            up_to: turns[oldest.max(own)].first_seq.saturating_sub(1),
        },
        _ => Plan::Capped,
    }
}

/// The last turn a summary of every entry up to `up_to` covers: its
/// number and what its person's message says (without its chips). `None`
/// when it covers no turn.
pub fn covered(entries: &[Entry], up_to: u64) -> Option<(u32, String)> {
    let turns = turns(entries, None);
    let last = turns.iter().rev().find(|t| t.first_seq <= up_to)?;
    let said = last.user.as_deref().map(|u| chips(u).1.to_owned());
    Some((last.n, said.unwrap_or_default()))
}

/// The turns a summary of every entry up to `up_to` stands for, after
/// the entry `after` (a prior summary's end), each as its seed block
/// uncut: what a helper reads (routes spec 8.3).
pub fn old_part(
    entries: &[Entry],
    after: Option<u64>,
    up_to: u64,
    label: &dyn Fn(&Route) -> String,
) -> Vec<String> {
    turns(entries, None)
        .iter()
        .filter(|t| t.first_seq <= up_to && after.is_none_or(|a| t.last_seq > a))
        .map(|t| turn_block(t, None, &vec![false; t.images.len()], label))
        .collect()
}

/// The range of turn numbers in `numbers`.
fn span(numbers: impl Iterator<Item = u32>) -> String {
    let all: Vec<u32> = numbers.collect();
    let first = all.iter().copied().min().unwrap_or(0);
    let last = all.iter().copied().max().unwrap_or(0);
    frame::range(first, last)
}

/// The seed for `input`, or `None` when there is nothing to send.
pub fn render(input: &Input) -> Option<Seed> {
    let delta = input.since.is_some();
    let target = input.target;
    let budget = target.budget();
    let turns = turns(input.entries, input.since);
    if turns.is_empty() {
        return None;
    }
    let summary = input.summary.filter(|_| !delta).map(|s| {
        let all = self::turns(input.entries, None);
        let block = summary_block(s, &all, budget, input.label);
        (s, block)
    });
    let choice = choose(
        &turns,
        target,
        summary.as_ref().map(|(s, b)| (*s, cost(b))),
        delta,
    );
    // The summary goes only when turns were left out for it.
    let summary = summary.filter(|_| !choice.uncut);
    let caps = (!choice.uncut).then(|| Caps::for_budget(budget));

    // Images: newest first, at most 8 and 20 MB, where the target takes
    // them.
    let mut attach: Vec<Vec<bool>> = turns.iter().map(|t| vec![false; t.images.len()]).collect();
    if target.images {
        let (mut count, mut bytes) = (0, 0u64);
        'pick: for &i in choice.sent.iter().rev() {
            for (j, image) in turns[i].images.iter().enumerate().rev() {
                if count == MAX_IMAGES || bytes + image.bytes > MAX_IMAGE_BYTES {
                    break 'pick;
                }
                count += 1;
                bytes += image.bytes;
                attach[i][j] = true;
            }
        }
    }
    let mut images = Vec::new();
    let mut blocks = Vec::new();
    if let Some((_, block)) = &summary {
        blocks.push(block.clone());
    }
    for &i in &choice.sent {
        let turn = &turns[i];
        blocks.push(turn_block(turn, caps.as_ref(), &attach[i], input.label));
        images.extend(
            turn.images
                .iter()
                .zip(&attach[i])
                .filter(|(_, a)| **a)
                .map(|(img, _)| img.clone()),
        );
    }

    let turns_attr = if delta {
        span(turns.iter().map(|t| t.n))
    } else {
        let last = turns.iter().map(|t| t.n).max().unwrap_or(0);
        frame::range(last.min(1), last)
    };
    let sent_attr = span(choice.sent.iter().map(|&i| turns[i].n));
    let text = frame::seed(delta, &turns_attr, &sent_attr, &blocks);

    let covered = summary.as_ref().map_or(0, |(s, _)| s.covers_to_seq);
    let left_out = (0..turns.len())
        .filter(|i| !choice.sent.contains(i) && turns[*i].last_seq > covered)
        .count();
    let to_seq = input.entries.last().map_or(0, |e| e.seq);
    let from_seq = match input.since {
        Some(since) => since + 1,
        None => choice.sent.first().map_or(to_seq, |&i| turns[i].first_seq),
    };
    let kind = if delta {
        pb::thread::SeedKind::Delta
    } else {
        pb::thread::SeedKind::Full
    };
    let sent = pb::thread::SeedSentEvent {
        kind: kind as i32,
        route: Some(target.route.clone()),
        from_seq,
        to_seq,
        summary_seq: summary.as_ref().map(|(s, _)| s.seq),
        tokens: estimate_text(&text) + images.len() as u64 * IMAGE_TOKENS,
        turns_sent: u32::try_from(choice.sent.len()).unwrap_or(u32::MAX),
        turns_left_out: u32::try_from(left_out).unwrap_or(u32::MAX),
        images_sent: u32::try_from(images.len()).unwrap_or(u32::MAX),
    };
    Some(Seed { text, images, sent })
}
