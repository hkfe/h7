//! A plugin tool call that reached H7's MCP endpoint passes the thread's
//! approval gate as a tool call of the thread (plugin API v3 14.1).
//!
//! - **Asked.** The endpoint sends a [`GateTool`]. The thread answers
//!   `Accepted` at once and sends the decision on the call's own channel
//!   when the gate has one: at once, or when the person answers the card.
//!   The card and its answer are the ones any tool call gets.
//! - **Once per call** (8.6). A backend may ask about the call before it
//!   makes it (Codex and ACP agents ask about some calls). The answer it
//!   got for the same tool and input in this turn stands, and with the
//!   backend's tool use id the gate's kept decision is reused
//!   ([`crate::approval::gate::Decided`]). Either way `tool.check` runs
//!   once.
//! - **Ends.** A call still waiting when the session ends gets no
//!   decision: its channel drops, and the endpoint denies it.

use std::collections::{BTreeMap, VecDeque};

use h7_backend_contract::{Approval, EventBody};
use h7_backend_runtime::Input;
use h7_kernel::{ActorFault, Ctx};
use serde_json::Value;

use crate::ThreadError;
use crate::actor::ThreadActor;
use crate::approval::narrow::plugin_tool;
use crate::approval::rules::H7_TOOLS;
use crate::msg::{GateTool, Gated, ThreadReply};

/// How many answers to the backend's own asks about H7's tools a thread
/// keeps for the MCP calls that follow them.
pub const ANSWERED_MAX: usize = 32;

/// What the request ids of the MCP endpoint's calls start with.
pub const MCP_REQUEST: &str = "mcp-";

/// The backend's own asks about H7's tools, and the answers they got, for
/// the MCP call that follows each. Memory only: cleared when the turn or
/// the session ends.
#[derive(Debug, Default)]
pub struct Asked {
    /// Not answered yet: request id to (tool, input).
    open: BTreeMap<String, (String, Value)>,
    /// (tool, input, answer), oldest first.
    answered: VecDeque<(String, Value, Approval)>,
}

impl Asked {
    /// The backend asked `request_id` about `tool` with `input`.
    pub fn asked(&mut self, request_id: String, tool: String, input: Value) {
        self.open.insert(request_id, (tool, input));
    }

    /// The backend's ask `request_id` got `approval`. Other ids change
    /// nothing. The oldest answer goes past [`ANSWERED_MAX`].
    pub fn answered(&mut self, request_id: &str, approval: &Approval) {
        let Some((tool, input)) = self.open.remove(request_id) else {
            return;
        };
        self.answered.push_back((tool, input, approval.clone()));
        while self.answered.len() > ANSWERED_MAX {
            self.answered.pop_front();
        }
    }

    /// The answer the backend got for `tool` with `input`, taken: one
    /// answer serves one call.
    pub fn take(&mut self, tool: &str, input: &Value) -> Option<Approval> {
        let at = (self.answered.iter()).position(|(t, i, _)| t == tool && i == input)?;
        self.answered.remove(at).map(|(_, _, approval)| approval)
    }

    pub fn clear(&mut self) {
        self.open.clear();
        self.answered.clear();
    }
}

impl ThreadActor {
    /// The MCP endpoint's [`GateTool`]: `Accepted`, and the decision on
    /// the call's channel; `Failed` for a thread never created.
    pub(crate) async fn gate_tool(
        &mut self,
        ctx: &Ctx,
        call: GateTool,
    ) -> Result<ThreadReply, ActorFault> {
        let Some(answer) = call.take_answer() else {
            return Ok(ThreadReply::Accepted);
        };
        if self.state.created.is_none() {
            let e = ThreadError::NotCreated {
                addr: self.me.clone(),
            };
            return Ok(ThreadReply::failed(&e));
        }
        // The name the gate and the rules know: `mcp__h7__<plugin>_<tool>`.
        let tool = plugin_tool(&call.tool).filter(|_| !call.tool.contains(['*', '?']));
        let Some(tool) = tool else {
            let why = format!("{} is not a plugin tool", call.tool);
            let _ = answer.send(Gated::Deny { why });
            return Ok(ThreadReply::Accepted);
        };
        // The backend asked about this call first: its answer stands.
        if let Some(approval) = self.h7_asked.take(&tool, &call.input) {
            let _ = answer.send(Gated::of(&approval));
            return Ok(ThreadReply::Accepted);
        }
        self.gated_next += 1;
        let request_id = format!("{MCP_REQUEST}{}", self.gated_next);
        self.gated.insert(request_id.clone(), answer);
        let body = EventBody::ApprovalNeeded {
            request_id,
            tool,
            input: call.input,
            tool_use_id: call.call,
        };
        self.gate(ctx, None, body).await?;
        Ok(ThreadReply::Accepted)
    }

    /// Whether `input` answers one of the MCP endpoint's calls: then it
    /// goes there, not to the backend. An answer to the backend's own ask
    /// about one of H7's tools is kept for the MCP call that follows.
    pub(crate) fn answer_gated(&mut self, input: &Input) -> bool {
        let Input::Approval {
            request_id,
            approval,
            ..
        } = input
        else {
            return false;
        };
        if let Some(answer) = self.gated.remove(request_id) {
            let _ = answer.send(Gated::of(approval));
            return true;
        }
        self.h7_asked.answered(request_id, approval);
        false
    }

    /// The backend asks `request_id` about `tool`: kept when it is one of
    /// H7's tools, so the MCP call that follows is not asked again.
    pub(crate) fn note_ask(&mut self, request_id: &str, tool: &str, input: &Value) {
        if tool.starts_with(H7_TOOLS) && !self.gated.contains_key(request_id) {
            self.h7_asked
                .asked(request_id.to_owned(), tool.to_owned(), input.clone());
        }
    }

    /// The session ended: the calls still waiting get no decision.
    pub(crate) fn end_gated(&mut self) {
        self.gated.clear();
        self.h7_asked.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deny(why: &str) -> Approval {
        Approval::Deny(why.into())
    }

    #[test]
    fn an_answer_serves_one_call_of_the_same_tool_and_input() {
        let mut asked = Asked::default();
        let input = serde_json::json!({"q": "x"});
        asked.asked("r1".into(), "mcp__h7__notes_search".into(), input.clone());
        assert_eq!(
            asked.take("mcp__h7__notes_search", &input),
            None,
            "not answered yet"
        );
        asked.answered("r1", &deny("no"));
        let other = serde_json::json!({"q": "y"});
        assert_eq!(asked.take("mcp__h7__notes_search", &other), None);
        assert_eq!(asked.take("mcp__h7__notes_list", &input), None);
        assert_eq!(
            asked.take("mcp__h7__notes_search", &input),
            Some(deny("no"))
        );
        assert_eq!(asked.take("mcp__h7__notes_search", &input), None, "taken");
    }

    #[test]
    fn the_oldest_answer_goes_past_the_cap() {
        let mut asked = Asked::default();
        for n in 0..=ANSWERED_MAX {
            let id = format!("r{n}");
            asked.asked(id.clone(), "mcp__h7__a_b".into(), Value::from(n));
            asked.answered(&id, &Approval::Allow);
        }
        assert_eq!(asked.take("mcp__h7__a_b", &Value::from(0)), None);
        let last = Value::from(ANSWERED_MAX);
        assert_eq!(asked.take("mcp__h7__a_b", &last), Some(Approval::Allow));
    }
}
