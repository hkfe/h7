//! Thread log entries in the schema's encoding: each record body becomes
//! the `pb::thread::<Kind>Event` of its log kind `thread.<kind>`.

use bytes::Bytes;
use h7_backend_contract::{EventBody, Level, SubagentKind, SubagentStatus, TurnStatus, Usage};
use h7_backend_runtime::codec::{CodecError, EntryCodec};
use h7_backend_runtime::mirror::{RecordBody, kinds};
use h7_services_api::pb::thread as t;
use prost::Message;

/// Encodes thread log records as the schema's `thread` events (Plan 7
/// decision 9): stored kind `thread.<kind>`, payload the Protobuf message.
#[derive(Debug, Default, Clone, Copy)]
pub struct SchemaCodec;

impl SchemaCodec {
    pub fn new() -> SchemaCodec {
        SchemaCodec
    }
}

/// A body the mirror never logs (it only goes live).
#[derive(Debug)]
struct LiveOnly(&'static str);

impl std::fmt::Display for LiveOnly {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} is a live-only body and is never logged", self.0)
    }
}

impl std::error::Error for LiveOnly {}

fn live_only(what: &'static str) -> CodecError {
    CodecError::Encode(Box::new(LiveOnly(what)))
}

fn json(v: &serde_json::Value) -> String {
    v.to_string()
}

fn status(s: TurnStatus) -> i32 {
    match s {
        TurnStatus::Completed => t::TurnStatus::Completed as i32,
        TurnStatus::Failed => t::TurnStatus::Failed as i32,
        TurnStatus::Interrupted => t::TurnStatus::Interrupted as i32,
    }
}

fn agent_kind(k: SubagentKind) -> i32 {
    match k {
        SubagentKind::Task => t::AgentKind::Task as i32,
        SubagentKind::Workflow => t::AgentKind::Workflow as i32,
        SubagentKind::Skill => t::AgentKind::Skill as i32,
        SubagentKind::Peer => t::AgentKind::Peer as i32,
        SubagentKind::Unknown => t::AgentKind::Unknown as i32,
    }
}

fn agent_status(s: SubagentStatus) -> i32 {
    match s {
        SubagentStatus::Completed => t::AgentStatus::Completed as i32,
        SubagentStatus::Failed => t::AgentStatus::Failed as i32,
        SubagentStatus::Stopped => t::AgentStatus::Stopped as i32,
        SubagentStatus::Interrupted => t::AgentStatus::Interrupted as i32,
    }
}

fn agent_status_name(s: SubagentStatus) -> &'static str {
    match s {
        SubagentStatus::Completed => "completed",
        SubagentStatus::Failed => "failed",
        SubagentStatus::Stopped => "stopped",
        SubagentStatus::Interrupted => "interrupted",
    }
}

fn level(l: Level) -> i32 {
    match l {
        Level::Info => t::Level::Info as i32,
        Level::Warn => t::Level::Warn as i32,
        Level::Error => t::Level::Error as i32,
    }
}

fn usage(u: &Usage) -> t::Usage {
    t::Usage {
        input_tokens: u.input_tokens,
        output_tokens: u.output_tokens,
        cache_read_tokens: u.cache_read_tokens,
        cache_write_tokens: u.cache_write_tokens,
        raw_json: json(&u.raw),
    }
}

fn event(body: &EventBody) -> Result<Vec<u8>, CodecError> {
    Ok(match body {
        EventBody::Started {
            session_id,
            model,
            cwd,
            mode,
            tools,
            mcp_servers,
            slash_commands,
        } => t::SessionStartedEvent {
            session_id: session_id.clone(),
            model: model.clone(),
            cwd: cwd.clone(),
            mode: mode.clone(),
            tools: tools.clone(),
            mcp_servers: mcp_servers.clone(),
            slash_commands: slash_commands.clone(),
        }
        .encode_to_vec(),
        EventBody::TurnStarted => t::TurnStartedEvent {}.encode_to_vec(),
        EventBody::TurnEnded {
            status: s,
            usage: u,
            context_tokens,
            context_window,
            cost_usd,
            duration_ms,
        } => t::TurnEndedEvent {
            status: status(*s),
            usage: Some(usage(u)),
            context_tokens: *context_tokens,
            context_window: *context_window,
            cost_usd: *cost_usd,
            duration_ms: *duration_ms,
        }
        .encode_to_vec(),
        EventBody::Text { text } => t::TextEvent { text: text.clone() }.encode_to_vec(),
        EventBody::Thinking { text } => t::ThinkingEvent { text: text.clone() }.encode_to_vec(),
        EventBody::ToolCall { id, name, input } => t::ToolCallEvent {
            id: id.clone(),
            name: name.clone(),
            input_json: json(input),
        }
        .encode_to_vec(),
        EventBody::ToolResult {
            id,
            output,
            is_error,
        } => t::ToolResultEvent {
            id: id.clone(),
            output: output.clone(),
            is_error: *is_error,
        }
        .encode_to_vec(),
        EventBody::ApprovalNeeded {
            request_id,
            tool,
            input,
            tool_use_id,
        } => t::ApprovalNeededEvent {
            request_id: request_id.clone(),
            tool: tool.clone(),
            input_json: json(input),
            tool_use_id: tool_use_id.clone(),
        }
        .encode_to_vec(),
        EventBody::Question {
            request_id,
            questions,
            input,
            tool_use_id,
        } => t::QuestionEvent {
            request_id: request_id.clone(),
            questions: questions
                .iter()
                .map(|q| t::Question {
                    question: q.question.clone(),
                    header: q.header.clone(),
                    multi_select: q.multi_select,
                    options: q
                        .options
                        .iter()
                        .map(|o| t::QuestionOption {
                            label: o.label.clone(),
                            description: o.description.clone(),
                        })
                        .collect(),
                })
                .collect(),
            input_json: json(input),
            tool_use_id: tool_use_id.clone(),
        }
        .encode_to_vec(),
        EventBody::ApprovalCancelled { request_id } => t::ApprovalCancelledEvent {
            request_id: request_id.clone(),
        }
        .encode_to_vec(),
        EventBody::TaskEnded {
            task_id,
            tool_use_id,
            status,
            summary,
        } => t::TaskEndedEvent {
            task_id: task_id.clone(),
            tool_use_id: tool_use_id.clone(),
            status: status.clone(),
            summary: summary.clone(),
        }
        .encode_to_vec(),
        // An opaque agent has no address: the mirror writes `AgentStarted`
        // and `AgentEnded` records for agents it addresses.
        EventBody::SubagentSpawned {
            kind,
            description,
            subagent_type,
            background,
            implicit,
            ..
        } => t::AgentStartedEvent {
            child: String::new(),
            parent: String::new(),
            kind: agent_kind(*kind),
            description: description.clone(),
            subagent_type: subagent_type.clone(),
            background: *background,
            implicit: *implicit,
            opaque: true,
        }
        .encode_to_vec(),
        EventBody::SubagentProgress { id, summary } => t::AgentProgressEvent {
            agent_id: id.as_str().to_owned(),
            summary: summary.clone(),
        }
        .encode_to_vec(),
        EventBody::SubagentFinished { status, result, .. } => t::AgentEndedEvent {
            child: String::new(),
            status: agent_status(*status),
            result: result.clone(),
        }
        .encode_to_vec(),
        EventBody::SubagentUsage {
            id,
            total_tokens,
            duration_ms,
        } => t::AgentUsageEvent {
            agent_id: id.as_str().to_owned(),
            total_tokens: *total_tokens,
            duration_ms: *duration_ms,
        }
        .encode_to_vec(),
        EventBody::Usage { output_tokens } => t::UsageEvent {
            output_tokens: *output_tokens,
        }
        .encode_to_vec(),
        EventBody::Limits(l) => t::LimitsEvent {
            session: l.session,
            weekly: l.weekly,
            resets_at_ms: l.resets_at_ms,
            limited: l.limited,
        }
        .encode_to_vec(),
        EventBody::Compacted {
            pre_tokens,
            post_tokens,
        } => t::CompactedEvent {
            pre_tokens: *pre_tokens,
            post_tokens: *post_tokens,
        }
        .encode_to_vec(),
        EventBody::ModelChanged { model } => t::ModelChangedEvent {
            model: model.clone(),
        }
        .encode_to_vec(),
        EventBody::ModeChanged { mode } => t::ModeChangedEvent { mode: mode.clone() }.encode_to_vec(),
        EventBody::Goal {
            condition,
            state,
            reason,
        } => t::GoalEvent {
            condition: condition.clone(),
            state: state.clone(),
            reason: reason.clone(),
        }
        .encode_to_vec(),
        EventBody::Hook {
            event,
            input,
            tool_use_id,
        } => t::HookEvent {
            event: event.clone(),
            input_json: json(input),
            tool_use_id: tool_use_id.clone(),
        }
        .encode_to_vec(),
        EventBody::Notice {
            level: l,
            code,
            text,
            cause,
            next,
        } => t::NoticeEvent {
            level: level(*l),
            code: code.clone(),
            text: text.clone(),
            cause: cause.clone(),
            next: next.clone(),
        }
        .encode_to_vec(),
        EventBody::TextDelta { .. } => return Err(live_only("text_delta")),
        EventBody::ThinkingStarted => return Err(live_only("thinking_started")),
        EventBody::ThinkingDelta { .. } => return Err(live_only("thinking_delta")),
        EventBody::ToolOutput { .. } => return Err(live_only("tool_output")),
        EventBody::ModelsOffered { .. } => return Err(live_only("models_offered")),
    })
}

/// A subagent lifecycle event folded into `agent_progress` (backends that do
/// not mirror subagents, Plan 6B `SubagentSupport::None`): the log kind says
/// `AgentProgressEvent`, so that is what is written.
fn folded(body: &EventBody) -> Option<t::AgentProgressEvent> {
    let (id, summary) = match body {
        EventBody::SubagentSpawned {
            id, description, ..
        } => (id, format!("started: {description}")),
        EventBody::SubagentFinished { id, status, result } => (
            id,
            format!("ended ({}): {result}", agent_status_name(*status)),
        ),
        EventBody::SubagentUsage {
            id,
            total_tokens,
            duration_ms,
        } => (id, format!("used {total_tokens} tokens in {duration_ms} ms")),
        _ => return None,
    };
    Some(t::AgentProgressEvent {
        agent_id: id.as_str().to_owned(),
        summary,
    })
}

impl EntryCodec for SchemaCodec {
    fn encode(&self, body: &RecordBody) -> Result<Bytes, CodecError> {
        let bytes = match body {
            RecordBody::Event(e) => event(e)?,
            RecordBody::AgentStarted {
                child,
                parent,
                kind,
                description,
                subagent_type,
                background,
                implicit,
                opaque,
            } => t::AgentStartedEvent {
                child: child.to_string(),
                parent: parent.to_string(),
                kind: agent_kind(*kind),
                description: description.clone(),
                subagent_type: subagent_type.clone(),
                background: *background,
                implicit: *implicit,
                opaque: *opaque,
            }
            .encode_to_vec(),
            RecordBody::AgentReopened { child } => t::AgentReopenedEvent {
                child: child.to_string(),
            }
            .encode_to_vec(),
            RecordBody::AgentEnded {
                child,
                status,
                result,
            } => t::AgentEndedEvent {
                child: child.to_string(),
                status: agent_status(*status),
                result: result.clone(),
            }
            .encode_to_vec(),
            RecordBody::UserMessage { text, images } => t::UserMessageEvent {
                text: text.clone(),
                images: u32::try_from(*images).unwrap_or(u32::MAX),
            }
            .encode_to_vec(),
            RecordBody::Approval {
                request_id,
                decision,
                edited,
                reason,
                mode,
            } => t::ApprovalEvent {
                request_id: request_id.clone(),
                decision: decision.clone(),
                edited_json: edited.as_ref().map(json),
                reason: reason.clone(),
                mode: mode.clone(),
            }
            .encode_to_vec(),
            RecordBody::Answer {
                request_id,
                answers,
            } => t::AnswerEvent {
                request_id: request_id.clone(),
                answers: answers.clone(),
            }
            .encode_to_vec(),
        };
        Ok(Bytes::from(bytes))
    }

    fn kind(&self, record_kind: &'static str) -> String {
        format!("thread.{record_kind}")
    }

    fn encode_as(&self, record_kind: &'static str, body: &RecordBody) -> Result<Bytes, CodecError> {
        if record_kind == kinds::AGENT_PROGRESS
            && let RecordBody::Event(e) = body
            && let Some(progress) = folded(e)
        {
            return Ok(Bytes::from(progress.encode_to_vec()));
        }
        self.encode(body)
    }
}
