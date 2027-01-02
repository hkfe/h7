//! The approval flow in the thread actor (spec 16: approval rules and
//! gate logic ported to the thread actor; Decision 8).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use h7_backend_contract::{Approval, EventBody, Precheck};
use h7_backend_runtime::Input;
use h7_kernel::{ActorFault, Address, Body, Ctx, Grant, Kind, Letter, MsgId};
use h7_services_api::{pb, rt};
use h7_warden::{Action, Origin, PathAccess, Paths, Request, Warden};
use prost::Message;
use serde_json::Value;

use crate::ThreadError;
use crate::actor::{SelfMsg, ThreadActor};
use crate::approval::gate::{
    Before, Eligible, Final, GateRequest, Offer, RuleScope, SUMMARY_TURN, Verdicts, ask_hooks,
    before, compose,
};
use crate::approval::kept::{KeptRules, eligible, offer};
use crate::approval::logins::{Touch, touches};
use crate::approval::rules::{PATCH, Rule};
use crate::codes;
use crate::grants::IssuedGrant;
use crate::kinds::{thread as tk, tree};
use crate::msg::ThreadReply;
use crate::session::{ToolCheck, ToolRefusal};

/// Prompt choice: allow this once.
pub const ALLOW: &str = "allow";
/// Prompt choice: deny.
pub const DENY: &str = "deny";
/// Prompt choice prefix: allow and keep the rule at a scope
/// (`always:session`, `always:folder`, `always:global`).
pub const ALWAYS: &str = "always:";

/// Prompt outcomes (`tree.prompt_closed`, Plan 8).
const ANSWERED: &str = "answered";
const TIMED_OUT: &str = "timed_out";
const CANCELLED: &str = "cancelled";

/// One approval or question the backend is waiting on, keyed by its
/// prompt id in `ThreadActor::asks`.
#[derive(Clone, Debug, PartialEq)]
pub struct OpenAsk {
    pub request_id: String,
    pub question: bool,
    pub tool: String,
    pub input: Value,
    pub offer: Option<Offer>,
    pub questions: Vec<String>,
    pub agent: Option<String>,
    /// The backend's id for the tool call the card asks about.
    pub tool_use_id: Option<String>,
}

/// A person's answer to an open ask, ready for the CLI.
pub(crate) struct Said {
    /// What the log keeps of it.
    pub answer: Option<String>,
    pub by: Option<String>,
    pub input: Input,
    /// A tool runs because of it.
    pub allows: bool,
}

const READ_TOOLS: &[&str] = &["Read", "Grep", "Glob", "LS", "NotebookRead"];
const WRITE_TOOLS: &[&str] = &["Edit", "MultiEdit", "Write", "NotebookEdit"];
const WEB_TOOLS: &[&str] = &["WebFetch", "WebSearch"];

fn under(cwd: &Path, p: &str) -> PathBuf {
    let path = Path::new(p);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}

/// A glob pattern that can reach outside the folder it is listed under:
/// absolute (`/x`, `\x`, `C:/x`), from a home (`~`), or climbing (`..`).
fn pattern_escapes(pattern: &str) -> bool {
    let p = Path::new(pattern);
    p.is_absolute()
        || p.has_root()
        || pattern.starts_with(['/', '\\', '~'])
        || pattern.as_bytes().get(1) == Some(&b':')
        || pattern.split(['/', '\\']).any(|part| part == "..")
}

/// Most characters of a person's answer or name kept in the log.
const MAX_LOGGED_CHARS: usize = 512;

fn bounded(s: String) -> String {
    if s.chars().nth(MAX_LOGGED_CHARS).is_none() {
        return s;
    }
    s.chars().take(MAX_LOGGED_CHARS).collect()
}

/// Milliseconds since the epoch (0 before it, saturating far after).
pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// The Warden action of a backend-run tool (Plan 4 rule 7): file tools
/// list their paths, web tools touch none, H7's own tools check
/// themselves, every other tool (shells) cannot be listed.
pub fn tool_action(tool: &str, input: &Value, cwd: &Path) -> Action {
    let name = tool.to_owned();
    let field = |k: &str| input.get(k).and_then(Value::as_str);
    if WEB_TOOLS.contains(&tool) {
        return Action::Tool {
            name,
            paths: Paths::None,
            web: true,
        };
    }
    if tool.starts_with("mcp__h7__") {
        return Action::Tool {
            name,
            paths: Paths::None,
            web: false,
        };
    }
    if tool == "Glob" && field("pattern").is_some_and(pattern_escapes) {
        // The pattern itself names where it reads (`/home/you/**`,
        // `../../**/.env`): the listed path would be the wrong one, so the
        // Warden gets no list (refused at I1, spec 8).
        return Action::Tool {
            name,
            paths: Paths::Unknown,
            web: false,
        };
    }
    if READ_TOOLS.contains(&tool) {
        let p = field("file_path")
            .or_else(|| field("path"))
            .or_else(|| field("notebook_path"));
        let path = p.map_or_else(|| cwd.to_path_buf(), |p| under(cwd, p));
        return Action::Tool {
            name,
            paths: Paths::Listed(vec![PathAccess::read(path)]),
            web: false,
        };
    }
    if WRITE_TOOLS.contains(&tool) {
        return match field("file_path").or_else(|| field("notebook_path")) {
            Some(p) => Action::Tool {
                name,
                paths: Paths::Listed(vec![PathAccess::write(under(cwd, p))]),
                web: false,
            },
            None => Action::Tool {
                name,
                paths: Paths::Unknown,
                web: false,
            },
        };
    }
    if tool == PATCH {
        let paths: Option<Vec<PathAccess>> =
            input
                .get("changes")
                .and_then(Value::as_array)
                .map(|changes| {
                    changes
                        .iter()
                        .filter_map(|c| c.get("path").and_then(Value::as_str))
                        .map(|p| PathAccess::write(under(cwd, p)))
                        .collect()
                });
        return match paths.filter(|p| !p.is_empty()) {
            Some(p) => Action::Tool {
                name,
                paths: Paths::Listed(p),
                web: false,
            },
            None => Action::Tool {
                name,
                paths: Paths::Unknown,
                web: false,
            },
        };
    }
    Action::Tool {
        name,
        paths: Paths::Unknown,
        web: false,
    }
}

/// The production `ToolCheck`: the Warden checks the tool against the
/// thread's grant (tools, I1 folder jail, read-only, budgets).
///
/// Relative tool paths resolve against `cwd_of(thread)`; the default is an
/// empty path until the system wiring sets it with `with_cwd`.
pub struct WardenTools {
    warden: Arc<Warden>,
    cwd_of: Arc<dyn Fn(&Address) -> PathBuf + Send + Sync>,
}

impl WardenTools {
    pub fn new(warden: Arc<Warden>) -> WardenTools {
        WardenTools {
            warden,
            cwd_of: Arc::new(|_| PathBuf::new()),
        }
    }

    /// Sets how a thread's folder is found (relative tool paths join it).
    pub fn with_cwd(
        mut self,
        cwd_of: impl Fn(&Address) -> PathBuf + Send + Sync + 'static,
    ) -> WardenTools {
        self.cwd_of = Arc::new(cwd_of);
        self
    }
}

impl ToolCheck for WardenTools {
    fn check_tool(
        &self,
        thread: &Address,
        grant: Option<&IssuedGrant>,
        tool: &str,
        input: &Value,
        now_ms: u64,
    ) -> Result<(), ToolRefusal> {
        let Some(g) = grant else {
            return Err(ToolRefusal {
                code: codes::THREAD_GRANT_FAILED,
                reason: "the thread has no grant".into(),
            });
        };
        let grant = Grant::Token(Bytes::from(g.token.as_bytes().to_vec()));
        let action = tool_action(tool, input, &(self.cwd_of)(thread));
        let req = Request {
            kind: Kind::Call,
            msg_id: MsgId::generate(),
            from: thread,
            to: thread,
            origin: Origin::Local,
            grant: &grant,
            action: &action,
        };
        self.warden
            .check(&req, now_ms)
            .map(|_| ())
            .map_err(|r| ToolRefusal {
                code: r.code(),
                reason: r.to_string(),
            })
    }
}

/// The prompt text of an approval: `Allow Bash: cargo test?`.
fn summary(tool: &str, input: &Value) -> String {
    let field = |k: &str| input.get(k).and_then(Value::as_str).map(str::to_owned);
    let what = field("command")
        .or_else(|| field("file_path"))
        .or_else(|| field("url"))
        .or_else(|| field("path"))
        .unwrap_or_default();
    if what.is_empty() {
        format!("Allow {tool}?")
    } else {
        format!("Allow {tool}: {what}?")
    }
}

/// Why a tool call on one of the user's logins is denied.
fn login_protected() -> String {
    format!(
        "{}: this holds one of the user's logins",
        codes::LOGIN_PROTECTED
    )
}

fn timed_out_why() -> String {
    format!("{}: nobody answered in time", codes::APPROVAL_TIMED_OUT)
}

impl ThreadActor {
    fn cwd(&self) -> PathBuf {
        self.state
            .created
            .as_ref()
            .map(|c| c.cwd.clone())
            .unwrap_or_default()
    }

    /// Sends an answer to the CLI that asked (nothing when it is gone),
    /// or to the MCP endpoint when the ask was its call (`tool_gate.rs`).
    async fn answer(&mut self, input: Input) {
        if self.answer_gated(&input) {
            return;
        }
        if let Some(hot) = &self.hot
            && let Err(e) = hot.send(input, None).await
        {
            self.notice(codes::THREAD_SESSION_FAILED, e.to_string());
        }
    }

    async fn open_prompt(
        &mut self,
        ctx: &Ctx,
        question: String,
        choices: Vec<String>,
        ask: OpenAsk,
    ) -> Result<(), ActorFault> {
        // One past the last folded entry: unique, because the open entry
        // takes at least this seq and the append folds it before the next
        // ask (the recorder may write first, so it is not always the
        // entry's own seq).
        let id = format!("p{}", self.state.head_seq + 1);
        let timeout = self.deps.prompt_timeout;
        let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
        let ev = pb::tree::PromptOpenEvent {
            id: id.clone(),
            question,
            choices,
            timeout_ms: Some(timeout_ms),
        };
        self.append(ctx, tree::PROMPT_OPEN, ev.encode_to_vec())
            .await?;
        self.asks.insert(id.clone(), ask);
        // Kept so an answer cancels it (a dropped Timer keeps running until
        // its deadline, Plan 1B); the incarnation's end cancels the rest.
        let timer = ctx.timer_after(timeout, Body::local(SelfMsg::PromptTimeout(id.clone())));
        self.prompt_timers.insert(id, timer);
        Ok(())
    }

    /// The prompt's own deadline: deny (or answer nothing to a question)
    /// and close it `timed_out`. A prompt already closed changes nothing.
    pub(crate) async fn prompt_deadline(
        &mut self,
        ctx: &Ctx,
        id: String,
    ) -> Result<(), ActorFault> {
        let Some(ask) = self.asks.get(&id).cloned() else {
            return Ok(());
        };
        let input = if ask.question {
            Input::Answer {
                request_id: ask.request_id.clone(),
                answers: BTreeMap::new(),
            }
        } else {
            Input::Approval {
                request_id: ask.request_id.clone(),
                approval: Approval::Deny(timed_out_why()),
                mode: None,
            }
        };
        self.remember_answer(&id, &input);
        // The log says the prompt is closed before the CLI hears about it.
        self.close_prompt(ctx, &id, TIMED_OUT, None, None).await?;
        self.answer(input).await;
        Ok(())
    }

    async fn close_prompt(
        &mut self,
        ctx: &Ctx,
        id: &str,
        outcome: &str,
        answer: Option<String>,
        by: Option<String>,
    ) -> Result<(), ActorFault> {
        self.asks.remove(id);
        if let Some(timer) = self.prompt_timers.remove(id) {
            timer.cancel();
        }
        let ev = pb::tree::PromptClosedEvent {
            id: id.to_owned(),
            outcome: outcome.to_owned(),
            answer,
            by,
        };
        self.append(ctx, tree::PROMPT_CLOSED, ev.encode_to_vec())
            .await
    }

    /// What a tool call touches of the user's logins and settings.
    fn touch(&self, tool: &str, input: &Value, cwd: &Path) -> Touch {
        let shield = self.deps.shield.as_ref();
        shield.map_or(Touch::None, |shield| touches(shield, tool, input, cwd))
    }

    /// The kept rules that cover a call, and the rule its card offers.
    /// Neither for a call that is asked every time, whatever was kept.
    fn covered(
        &self,
        touch: Touch,
        kept: &KeptRules,
        tool: &str,
        input: &Value,
        cwd: &Path,
    ) -> (Vec<Eligible>, Option<Offer>) {
        if touch == Touch::Ask {
            return (Vec::new(), None);
        }
        (
            eligible(kept, &self.deps.rules, cwd, tool, input),
            offer(tool, input, self.deps.keep_rules),
        )
    }

    /// The gate: the Warden, then kept rules, plugin hooks and a prompt.
    pub(crate) async fn gate(
        &mut self,
        ctx: &Ctx,
        agent: Option<String>,
        body: EventBody,
    ) -> Result<(), ActorFault> {
        // The call may change an agent-written plugin: it is marked
        // before anything answers, a stopping session's pass too (plugin
        // API v3 17.5).
        if let EventBody::ApprovalNeeded { tool, input, .. }
        | EventBody::ToolPrecheck { tool, input, .. } = &body
        {
            self.deps.tools.will_run(&self.me, tool, input);
        }
        if self.cooling || self.summarizing {
            // The session is stopping: a prompt would only be cancelled a
            // moment later (and flash on every client), so answer now. A
            // summary turn runs no tool and asks the person nothing.
            let reason = if self.summarizing {
                SUMMARY_TURN
            } else {
                "the session is stopping"
            };
            match body {
                EventBody::ApprovalNeeded { request_id, .. } => {
                    let why = format!("{}: {reason}", codes::APPROVAL_DENIED);
                    self.answer(Input::Approval {
                        request_id,
                        approval: Approval::Deny(why),
                        mode: None,
                    })
                    .await;
                }
                EventBody::Question { request_id, .. } => {
                    self.answer(Input::Answer {
                        request_id,
                        answers: BTreeMap::new(),
                    })
                    .await;
                }
                // A summary turn runs no tool; a stopping session decides
                // as it would have.
                EventBody::ToolPrecheck { request_id, .. } => {
                    let precheck = if self.summarizing {
                        Precheck::Deny(format!("{}: {reason}", codes::APPROVAL_DENIED))
                    } else {
                        Precheck::Pass
                    };
                    self.answer(Input::Precheck {
                        request_id,
                        precheck,
                    })
                    .await;
                }
                _ => {}
            }
            return Ok(());
        }
        match body {
            EventBody::ApprovalNeeded {
                request_id,
                tool,
                input,
                tool_use_id,
            } => {
                self.note_ask(&request_id, &tool, &input);
                self.store_flush_before_tool().await;
                if let Err(refusal) = self.deps.tools.check_tool(
                    &self.me,
                    self.grant.as_ref(),
                    &tool,
                    &input,
                    now_ms(),
                ) {
                    let why = format!("{}: {}", refusal.code, refusal.reason);
                    self.answer(Input::Approval {
                        request_id,
                        approval: Approval::Deny(why),
                        mode: None,
                    })
                    .await;
                    return Ok(());
                }
                let cwd = self.cwd();
                let touch = self.touch(&tool, &input, &cwd);
                if touch == Touch::Login {
                    self.answer(Input::Approval {
                        request_id,
                        approval: Approval::Deny(login_protected()),
                        mode: None,
                    })
                    .await;
                    return Ok(());
                }
                let kept = KeptRules {
                    session: self.state.session_rules.clone(),
                    config: self.deps.kept.config.clone(),
                };
                let (el, off) = self.covered(touch, &kept, &tool, &input, &cwd);
                let call = tool_use_id;
                // The person already answered this call's card: one card
                // per call (plugin API v3 8.6).
                if let Some(approval) = call.as_deref().and_then(|id| self.decided.answer(id)) {
                    let approval = approval.clone();
                    if !matches!(approval, Approval::Deny(_)) {
                        self.store_flush_before_tool().await;
                    }
                    self.answer(Input::Approval {
                        request_id,
                        approval,
                        mode: None,
                    })
                    .await;
                    return Ok(());
                }
                let req = GateRequest {
                    thread: self.me.clone(),
                    request_id: request_id.clone(),
                    tool: tool.clone(),
                    input: input.clone(),
                    cwd,
                    agent_id: agent.clone(),
                    tool_use_id: call.clone(),
                    mode: String::new(),
                    turn: 0,
                    backend: String::new(),
                    eligible: el.clone(),
                    offer: off.clone(),
                };
                let verdicts = self.verdicts(ctx, req).await?;
                match compose(&el, off, verdicts.as_ref()) {
                    Final::Allow { .. } => {
                        self.answer(Input::Approval {
                            request_id,
                            approval: Approval::Allow,
                            mode: None,
                        })
                        .await;
                    }
                    Final::Deny { by, reason } => {
                        let why = format!("{}: {by}: {reason}", codes::APPROVAL_DENIED);
                        self.answer(Input::Approval {
                            request_id,
                            approval: Approval::Deny(why),
                            mode: None,
                        })
                        .await;
                    }
                    Final::Ask { offer } => {
                        let mut choices = vec![ALLOW.to_owned(), DENY.to_owned()];
                        if let Some(o) = &offer {
                            choices
                                .extend(o.scopes.iter().map(|s| format!("{ALWAYS}{}", s.name())));
                        }
                        let question = summary(&tool, &input);
                        let ask = OpenAsk {
                            request_id,
                            question: false,
                            tool,
                            input,
                            offer,
                            questions: vec![],
                            agent,
                            tool_use_id: call,
                        };
                        self.open_prompt(ctx, question, choices, ask).await?;
                    }
                }
            }
            EventBody::ToolPrecheck {
                request_id,
                tool,
                input,
                tool_use_id,
            } => {
                // The backend asks before it decides (Claude's
                // `PreToolUse`): the chain runs once for the call, and an
                // ask comes back as an approval request that reuses it.
                let cwd = self.cwd();
                let touch = self.touch(&tool, &input, &cwd);
                if touch == Touch::Login {
                    self.answer(Input::Precheck {
                        request_id,
                        precheck: Precheck::Deny(login_protected()),
                    })
                    .await;
                    return Ok(());
                }
                let kept = KeptRules {
                    session: self.state.session_rules.clone(),
                    config: self.deps.kept.config.clone(),
                };
                let (el, off) = self.covered(touch, &kept, &tool, &input, &cwd);
                let req = GateRequest {
                    thread: self.me.clone(),
                    request_id: request_id.clone(),
                    eligible: el,
                    offer: off,
                    tool,
                    input,
                    cwd,
                    agent_id: agent,
                    tool_use_id,
                    mode: String::new(),
                    turn: 0,
                    backend: String::new(),
                };
                let verdicts = self.verdicts(ctx, req).await?;
                let precheck = match before(verdicts.as_ref()) {
                    Before::Pass => Precheck::Pass,
                    Before::Ask => Precheck::Ask,
                    Before::Deny { by, reason } => {
                        Precheck::Deny(format!("{}: {by}: {reason}", codes::APPROVAL_DENIED))
                    }
                };
                self.answer(Input::Precheck {
                    request_id,
                    precheck,
                })
                .await;
            }
            EventBody::Question {
                request_id,
                questions,
                ..
            } => {
                let texts: Vec<String> = questions.iter().map(|q| q.question.clone()).collect();
                let choices = questions
                    .first()
                    .map(|q| q.options.iter().map(|o| o.label.clone()).collect())
                    .unwrap_or_default();
                let question = texts.join("\n");
                let ask = OpenAsk {
                    request_id,
                    question: true,
                    tool: String::new(),
                    input: Value::Null,
                    offer: None,
                    questions: texts,
                    agent,
                    tool_use_id: None,
                };
                self.open_prompt(ctx, question, choices, ask).await?;
            }
            EventBody::ApprovalCancelled { request_id } => {
                let ids: Vec<String> = self
                    .asks
                    .iter()
                    .filter(|(_, a)| a.request_id == request_id)
                    .map(|(id, _)| id.clone())
                    .collect();
                for id in ids {
                    self.close_prompt(ctx, &id, CANCELLED, None, None).await?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// The hooks' answers to `req`: the ones kept for its call, else the
    /// chain's, logged and kept for the call. One decision per call, so
    /// `tool.check` does not run twice (plugin API v3 8.6). The thread
    /// fills in its mode, turn and backend.
    async fn verdicts(
        &mut self,
        ctx: &Ctx,
        mut req: GateRequest,
    ) -> Result<Option<Verdicts>, ActorFault> {
        let call = req.tool_use_id.clone();
        if let Some(kept) = call.as_deref().and_then(|id| self.decided.get(id)) {
            return Ok(kept.clone());
        }
        req.mode = (self.state.mode.clone()).unwrap_or_else(|| "default".into());
        // Gate requests come while a turn runs: this is its `turn_started`
        // seq.
        req.turn = self.state.turn_seq;
        req.backend = (self.state.route().map(|r| r.backend.clone()))
            .or_else(|| self.state.created.as_ref().map(|c| c.backend.clone()))
            .unwrap_or_default();
        let verdicts = ask_hooks(self.deps.hooks.as_ref(), req).await;
        for ev in verdicts.iter().flat_map(|v| v.hooked.iter()) {
            self.append(ctx, tk::HOOKED, ev.encode_to_vec()).await?;
        }
        for rule in verdicts.iter().flat_map(|v| &v.backend_bound) {
            self.notice(
                codes::THREAD_RULE_BACKEND_BOUND,
                format!("{rule} names a tool only one backend has, so it matches only there"),
            );
        }
        if let Some(id) = call {
            self.decided.keep(id, verdicts.clone());
        }
        Ok(verdicts)
    }

    /// The recorder's buffer reaches disk before a tool runs (Plan 2).
    async fn store_flush_before_tool(&self) {
        if let Err(e) = self.deps.store.before_tool(&self.me).await {
            self.notice(codes::STORE_TROUBLE, e.to_string());
        }
    }

    /// Closes every open prompt, an earlier incarnation's too (the set is
    /// folded from the log): the CLI that asked is gone.
    pub(crate) async fn cancel_open(&mut self, ctx: &Ctx) -> Result<(), ActorFault> {
        let ids: Vec<String> = self.state.open_prompts.iter().cloned().collect();
        for id in ids {
            self.close_prompt(ctx, &id, CANCELLED, None, None).await?;
        }
        self.asks.clear();
        self.decided.clear();
        self.end_gated();
        for (_, timer) in std::mem::take(&mut self.prompt_timers) {
            timer.cancel();
        }
        Ok(())
    }

    /// Keeps the offered rule at `scope`; a scope the offer did not name
    /// keeps nothing.
    pub(crate) async fn keep(&mut self, ctx: &Ctx, ask: &OpenAsk, scope: RuleScope) {
        let Some(offer) = ask.offer.as_ref().filter(|o| o.scopes.contains(&scope)) else {
            return;
        };
        let rule = offer.rule.clone();
        match scope {
            RuleScope::Session => {
                let ev = pb::thread::RuleAddedEvent {
                    scope: RuleScope::Session.name().into(),
                    rule: rule_spec(&rule, &self.cwd()),
                };
                if let Err(e) = self.append(ctx, tk::RULE_ADDED, ev.encode_to_vec()).await {
                    self.notice(codes::RULE_SAVE_FAILED, e.to_string());
                }
            }
            RuleScope::Folder | RuleScope::Global => {
                // `rules.json` is written atomically with an fsync: on the
                // blocking pool, so the runtime's worker is not held up.
                let rules = self.deps.rules.clone();
                let cwd = self.cwd();
                match tokio::task::spawn_blocking(move || rules.add(scope, &cwd, rule)).await {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => self.notice(e.code(), e.to_string()),
                    Err(e) => self.notice(codes::RULE_SAVE_FAILED, e.to_string()),
                }
            }
            RuleScope::Config => {}
        }
    }

    /// `prompt.reply` (Plan 8 `prompt.toml`): the first reply for an open
    /// prompt answers the CLI; a reply for a closed or unknown prompt of
    /// this thread changes nothing and is still `ok`. A body that is not a
    /// `reply` call for a prompt of this thread is refused
    /// (`h7/thread_bad_message`).
    ///
    /// Order (spec 6, "synced before a tool runs"): the kept rule and
    /// `tree.prompt_closed` are appended and flushed, and only then does the
    /// CLI hear the answer, so a crash can never leave a tool that ran
    /// behind a prompt the log calls cancelled.
    pub(crate) async fn prompt_reply(
        &mut self,
        ctx: &Ctx,
        letter: &Letter,
        body: Body,
    ) -> Result<Option<Body>, ActorFault> {
        let decoded = body.as_wire().map(|b| pb::common::Call::decode(b.as_ref()));
        let call = match decoded {
            Some(Ok(call)) => call,
            _ => match body.take::<pb::common::Call>() {
                Ok(call) => call,
                Err(_) => {
                    let e = ThreadError::BadMessage {
                        addr: self.me.clone(),
                        what: "not a thread message",
                    };
                    return Ok(Some(Body::local(ThreadReply::failed(&e))));
                }
            },
        };
        let ok = || {
            Some(Body::wire(
                pb::common::Reply {
                    result: Some(pb::common::reply::Result::Ok(Vec::new())),
                    ..pb::common::Reply::default()
                }
                .encode_to_vec(),
            ))
        };
        // Built as a service error so the reply carries `problem`.
        let refused = |what: &str| {
            crate::calls::failed(rt::ServiceError::new(
                codes::THREAD_BAD_MESSAGE,
                what,
                codes::next_step(codes::THREAD_BAD_MESSAGE),
            ))
        };
        if !matches!(&call.target, Some(pb::common::call::Target::Method(m)) if m == "reply") {
            return Ok(refused("not a prompt reply"));
        }
        let Ok(req) = pb::prompt::ReplyRequest::decode(call.args.as_slice()) else {
            return Ok(refused("the reply does not decode"));
        };
        let prompt = req.prompt.parse::<Address>().ok();
        let Some(id) = prompt
            .as_ref()
            .filter(|p| p.parent().as_ref() == Some(&self.me) && p.kind() == Some("prompt"))
            .and_then(|p| p.id().map(str::to_owned))
        else {
            return Ok(refused("not a prompt of this thread"));
        };
        let Some(ask) = self.asks.get(&id).cloned() else {
            return Ok(ok());
        };
        // Only the gateway's prompt desk may say who answered; anyone else
        // is recorded as itself.
        let from_desk = letter.from.kind() == Some("gateway")
            && letter.from.parent() == Some(self.me.node_address());
        let by = if from_desk {
            req.by.clone().map(bounded)
        } else {
            Some(bounded(letter.from.to_string()))
        };
        let answer = req.answer.clone().map(bounded);
        let (input, allows) = if ask.question {
            let mut answers = BTreeMap::new();
            if let (Some(answer), Some(q)) = (
                req.answer.clone().filter(|_| !req.timed_out),
                ask.questions.first(),
            ) {
                answers.insert(q.clone(), answer);
            }
            let input = Input::Answer {
                request_id: ask.request_id.clone(),
                answers,
            };
            (input, false)
        } else {
            let said = req.answer.clone().unwrap_or_default();
            let approval = if req.timed_out {
                Approval::Deny(timed_out_why())
            } else if said == ALLOW {
                Approval::Allow
            } else if let Some(scope) = said.strip_prefix(ALWAYS).and_then(RuleScope::parse) {
                self.keep(ctx, &ask, scope).await;
                Approval::Allow
            } else {
                Approval::Deny(format!(
                    "{}: denied by {}",
                    codes::APPROVAL_DENIED,
                    by.as_deref().unwrap_or("a person")
                ))
            };
            let allows = matches!(approval, Approval::Allow);
            let input = Input::Approval {
                request_id: ask.request_id.clone(),
                approval,
                mode: None,
            };
            (input, allows)
        };
        let outcome = if req.timed_out { TIMED_OUT } else { ANSWERED };
        self.remember_answer(&id, &input);
        self.close_prompt(ctx, &id, outcome, answer, by).await?;
        if allows {
            self.store_flush_before_tool().await;
        }
        self.answer(input).await;
        Ok(ok())
    }

    /// The open ask with the CLI's `request_id` and its prompt's id.
    pub(crate) fn open_ask(&self, request_id: &str, question: bool) -> Option<(String, OpenAsk)> {
        self.asks
            .iter()
            .find(|(_, ask)| ask.request_id == request_id && ask.question == question)
            .map(|(id, ask)| (id.clone(), ask.clone()))
    }

    /// Keeps the answer to the card `id` for its tool call, so a second
    /// request for the call gets it without a second card.
    fn remember_answer(&mut self, id: &str, input: &Input) {
        let call = self.asks.get(id).and_then(|a| a.tool_use_id.clone());
        if let (Some(call), Input::Approval { approval, .. }) = (call, input) {
            self.decided.answered(call, approval.clone());
        }
    }

    /// The Warden's word on an input a person edited.
    pub(crate) fn check_edited(&self, tool: &str, input: &Value) -> Result<(), ToolRefusal> {
        self.deps
            .tools
            .check_tool(&self.me, self.grant.as_ref(), tool, input, now_ms())
    }

    /// Closes the prompt `id` with a client's answer, in the log first (see
    /// `prompt_reply`), then tells the CLI.
    pub(crate) async fn answer_ask(
        &mut self,
        ctx: &Ctx,
        id: &str,
        said: Said,
    ) -> Result<(), ActorFault> {
        let (answer, by) = (said.answer.map(bounded), said.by.map(bounded));
        self.remember_answer(id, &said.input);
        self.close_prompt(ctx, id, ANSWERED, answer, by).await?;
        if said.allows {
            self.store_flush_before_tool().await;
        }
        self.answer(said.input).await;
        Ok(())
    }
}

/// The written spec of a rule (`Bash(cargo test)`, `Edit(/w/src)`...),
/// the form `Rule::parse_spec` reads back from `thread.rule_added`. A file
/// rule for "this folder" (an empty folder) is written with the thread's
/// folder, because `parse_spec` needs a folder.
fn rule_spec(rule: &Rule, cwd: &Path) -> String {
    match rule {
        Rule::Tool(t) => t.clone(),
        Rule::Command { tool, words } => format!("{tool}({})", words.join(" ")),
        Rule::Files { tool, dir } if dir.as_os_str().is_empty() => {
            format!("{tool}({})", cwd.display())
        }
        Rule::Files { tool, dir } => format!("{tool}({})", dir.display()),
        Rule::Host { tool, host } => format!("{tool}({host})"),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::path::{Path, PathBuf};

    use serde_json::json;

    use super::{rule_spec, summary};
    use crate::approval::rules::Rule;

    #[test]
    fn a_kept_rule_spec_parses_back_to_the_same_rule() {
        let cwd = Path::new("/w");
        let rules = [
            Rule::Command {
                tool: "Bash".into(),
                words: vec!["cargo".into(), "test".into()],
            },
            Rule::Files {
                tool: "Edit".into(),
                dir: PathBuf::from("src"),
            },
            Rule::Host {
                tool: "WebFetch".into(),
                host: "docs.rs".into(),
            },
        ];
        for rule in rules {
            let spec = rule_spec(&rule, cwd);
            assert_eq!(Rule::parse_spec(&spec).unwrap(), rule, "{spec}");
        }
    }

    #[test]
    fn a_file_rule_for_this_folder_names_the_folder() {
        let rule = Rule::Files {
            tool: "Edit".into(),
            dir: PathBuf::new(),
        };
        assert_eq!(rule_spec(&rule, Path::new("/w")), "Edit(/w)");
    }

    #[test]
    fn the_prompt_names_the_tool_and_what_it_touches() {
        assert_eq!(
            summary("Bash", &json!({"command": "cargo test"})),
            "Allow Bash: cargo test?"
        );
        assert_eq!(summary("Glob", &json!({})), "Allow Glob?");
    }
}
