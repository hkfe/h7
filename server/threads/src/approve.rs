//! The approval flow in the thread actor (spec 16: approval rules and
//! gate logic ported to the thread actor; Decision 8).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use h7_backend_contract::{Approval, EventBody};
use h7_backend_runtime::Input;
use h7_kernel::{ActorFault, Address, Body, Ctx, Grant, Kind, Letter, MsgId};
use h7_services_api::pb;
use h7_warden::{Action, Origin, PathAccess, Paths, Request, Warden};
use prost::Message;
use serde_json::Value;

use crate::ThreadError;
use crate::actor::{SelfMsg, ThreadActor};
use crate::approval::gate::{Final, GateRequest, Offer, RuleScope, ask_hooks, compose};
use crate::approval::kept::{KeptRules, eligible, offer};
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

/// Milliseconds since the epoch (0 before it, saturating far after).
fn now_ms() -> u64 {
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

    /// Sends an answer to the CLI that asked (nothing when it is gone).
    async fn answer(&mut self, input: Input) {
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
        // Dropping a Timer leaves it running (Plan 1B); the incarnation's
        // end cancels it, and `start` closes prompts left open.
        let _ = ctx.timer_after(timeout, Body::local(SelfMsg::PromptTimeout(id)));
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
        self.answer(input).await;
        self.close_prompt(ctx, &id, TIMED_OUT, None, None).await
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
        let ev = pb::tree::PromptClosedEvent {
            id: id.to_owned(),
            outcome: outcome.to_owned(),
            answer,
            by,
        };
        self.append(ctx, tree::PROMPT_CLOSED, ev.encode_to_vec())
            .await
    }

    /// The gate: the Warden, then kept rules, plugin hooks and a prompt.
    pub(crate) async fn gate(
        &mut self,
        ctx: &Ctx,
        agent: Option<String>,
        body: EventBody,
    ) -> Result<(), ActorFault> {
        match body {
            EventBody::ApprovalNeeded {
                request_id,
                tool,
                input,
                tool_use_id,
            } => {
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
                let kept = KeptRules {
                    session: self.state.session_rules.clone(),
                    config: self.deps.kept.config.clone(),
                };
                let el = eligible(&kept, &self.deps.rules, &cwd, &tool, &input);
                let off = offer(&tool, &input, self.deps.keep_rules);
                let req = GateRequest {
                    thread: self.me.clone(),
                    request_id: request_id.clone(),
                    tool: tool.clone(),
                    input: input.clone(),
                    cwd,
                    agent_id: agent.clone(),
                    tool_use_id,
                    mode: self
                        .state
                        .created
                        .as_ref()
                        .and_then(|c| c.mode.clone())
                        .unwrap_or_else(|| "default".into()),
                    eligible: el.clone(),
                    offer: off.clone(),
                };
                let verdicts = ask_hooks(self.deps.hooks.as_ref(), req).await;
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
                        };
                        self.open_prompt(ctx, question, choices, ask).await?;
                    }
                }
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
        Ok(())
    }

    /// Keeps the offered rule at `scope`; a scope the offer did not name
    /// keeps nothing.
    async fn keep(&mut self, ctx: &Ctx, ask: &OpenAsk, scope: RuleScope) {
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
                if let Err(e) = self.deps.rules.add(scope, &self.cwd(), rule) {
                    self.notice(e.code(), e.to_string());
                }
            }
            RuleScope::Config => {}
        }
    }

    /// `prompt.reply` (Plan 8 `prompt.toml`): the first reply for an open
    /// prompt answers the CLI; any other reply changes nothing. A body that
    /// is not a `Call` keeps the bad-message answer.
    pub(crate) async fn prompt_reply(
        &mut self,
        ctx: &Ctx,
        _letter: &Letter,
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
                }
                .encode_to_vec(),
            ))
        };
        let is_reply =
            matches!(&call.target, Some(pb::common::call::Target::Method(m)) if m == "reply");
        let Ok(req) = pb::prompt::ReplyRequest::decode(call.args.as_slice()) else {
            return Ok(ok());
        };
        let prompt = req.prompt.parse::<Address>().ok();
        let id = prompt
            .as_ref()
            .filter(|p| p.parent().as_ref() == Some(&self.me) && p.kind() == Some("prompt"))
            .and_then(|p| p.id().map(str::to_owned));
        let (true, Some(id)) = (is_reply, id) else {
            return Ok(ok());
        };
        let Some(ask) = self.asks.get(&id).cloned() else {
            return Ok(ok());
        };
        if ask.question {
            let mut answers = BTreeMap::new();
            if let (Some(answer), Some(q)) = (
                req.answer.clone().filter(|_| !req.timed_out),
                ask.questions.first(),
            ) {
                answers.insert(q.clone(), answer);
            }
            self.answer(Input::Answer {
                request_id: ask.request_id.clone(),
                answers,
            })
            .await;
        } else {
            let answer = req.answer.clone().unwrap_or_default();
            let approval = if req.timed_out {
                Approval::Deny(timed_out_why())
            } else if answer == ALLOW {
                Approval::Allow
            } else if let Some(scope) = answer.strip_prefix(ALWAYS).and_then(RuleScope::parse) {
                self.keep(ctx, &ask, scope).await;
                Approval::Allow
            } else {
                Approval::Deny(format!(
                    "denied by {}",
                    req.by.clone().unwrap_or_else(|| "a person".into())
                ))
            };
            self.answer(Input::Approval {
                request_id: ask.request_id.clone(),
                approval,
                mode: None,
            })
            .await;
        }
        let outcome = if req.timed_out { TIMED_OUT } else { ANSWERED };
        self.close_prompt(ctx, &id, outcome, req.answer, req.by)
            .await?;
        Ok(ok())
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
