//! The SDK's stream events as backend events, and the finished message as
//! conversation blocks. The SDK's accumulator builds the message.

use anthropic::streaming::{AccumulateError, MessageAccumulator};
use anthropic::types::messages::MessageStreamEvent;
use h7_backend_contract::{BackendEvent, EventBody, ModelSpec, Usage, codes};
use serde_json::{Value, json};

use crate::request::AssistantBlock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    EndTurn,
    ToolUse,
    MaxTokens,
    StopSequence,
    PauseTurn,
    Refusal,
    Other,
}

impl StopReason {
    pub fn parse(text: &str) -> StopReason {
        match text {
            "end_turn" => StopReason::EndTurn,
            "tool_use" => StopReason::ToolUse,
            "max_tokens" => StopReason::MaxTokens,
            "stop_sequence" => StopReason::StopSequence,
            "pause_turn" => StopReason::PauseTurn,
            "refusal" => StopReason::Refusal,
            _ => StopReason::Other,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolUse {
    pub id: String,
    pub name: String,
    pub input: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Finished {
    pub blocks: Vec<AssistantBlock>,
    pub tool_uses: Vec<ToolUse>,
    pub stop: StopReason,
    pub usage: Usage,
}

#[derive(Debug, thiserror::Error)]
pub enum StreamError {
    #[error("a {event} event came before message_start")]
    Order { event: String },
    #[error("the reply stream did not add up to a complete message")]
    Incomplete(#[source] AccumulateError),
    #[error("the input of tool call {id} is not complete JSON")]
    ToolJson { id: String },
}

impl StreamError {
    pub fn code(&self) -> &'static str {
        codes::TURN_FAILED
    }
}

/// The key the SDK's accumulator stores an incomplete tool input under.
const INVALID_JSON: &str = "INVALID_JSON";

#[derive(Debug, Default)]
pub struct StreamMapper {
    acc: MessageAccumulator,
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

/// One finished content block as the conversation keeps it.
fn block(value: Value) -> Result<AssistantBlock, StreamError> {
    Ok(match value["type"].as_str().unwrap_or_default() {
        "text" => AssistantBlock::Text(text(&value["text"])),
        "thinking" => AssistantBlock::Thinking {
            thinking: text(&value["thinking"]),
            signature: text(&value["signature"]),
        },
        "redacted_thinking" => AssistantBlock::RedactedThinking {
            data: text(&value["data"]),
        },
        "tool_use" => {
            let id = text(&value["id"]);
            let input = match &value["input"] {
                Value::Null => json!({}),
                input if input.get(INVALID_JSON).is_some() => {
                    return Err(StreamError::ToolJson { id });
                }
                input => input.clone(),
            };
            AssistantBlock::ToolUse {
                id,
                name: text(&value["name"]),
                input,
            }
        }
        _ => AssistantBlock::Raw(value),
    })
}

impl StreamMapper {
    pub fn new() -> StreamMapper {
        StreamMapper::default()
    }

    pub fn event(&mut self, event: &MessageStreamEvent) -> Result<Vec<BackendEvent>, StreamError> {
        if self.acc.message_so_far().is_none() {
            match event {
                MessageStreamEvent::MessageStart(_) => {}
                MessageStreamEvent::MessageDelta(_)
                | MessageStreamEvent::MessageStop(_)
                | MessageStreamEvent::ContentBlockStart(_)
                | MessageStreamEvent::ContentBlockDelta(_)
                | MessageStreamEvent::ContentBlockStop(_) => {
                    return Err(StreamError::Order {
                        event: event.kind().to_owned(),
                    });
                }
                // A kind of stream event this build does not know: nothing
                // to map, before or after the start.
                _ => return Ok(Vec::new()),
            }
        }
        self.acc.push(event);
        let data = serde_json::to_value(event).unwrap_or(Value::Null);
        let mut out = Vec::new();
        match data["type"].as_str().unwrap_or_default() {
            "content_block_start" => {
                if matches!(
                    data["content_block"]["type"].as_str(),
                    Some("thinking" | "redacted_thinking")
                ) {
                    out.push(EventBody::ThinkingStarted);
                }
            }
            "content_block_delta" => match data["delta"]["type"].as_str().unwrap_or_default() {
                "text_delta" => out.push(EventBody::TextDelta {
                    text: text(&data["delta"]["text"]),
                }),
                "thinking_delta" => out.push(EventBody::ThinkingDelta {
                    text: text(&data["delta"]["thinking"]),
                }),
                _ => {}
            },
            "content_block_stop" => {
                let index = data["index"]
                    .as_u64()
                    .and_then(|i| usize::try_from(i).ok())
                    .unwrap_or(usize::MAX);
                // Only the block that just finished, not the whole message.
                let finished = self
                    .acc
                    .message_so_far()
                    .and_then(|message| message.content.get(index))
                    .and_then(|block| serde_json::to_value(block).ok());
                match finished.map(block).transpose()? {
                    Some(AssistantBlock::Text(t)) => out.push(EventBody::Text { text: t }),
                    Some(AssistantBlock::Thinking { thinking, .. }) => {
                        out.push(EventBody::Thinking { text: thinking })
                    }
                    Some(AssistantBlock::ToolUse { id, name, input }) => {
                        out.push(EventBody::ToolCall { id, name, input })
                    }
                    Some(AssistantBlock::RedactedThinking { .. } | AssistantBlock::Raw(_))
                    | None => {}
                }
            }
            _ => {}
        }
        Ok(out.into_iter().map(BackendEvent::main).collect())
    }

    pub fn finish(self) -> Result<Finished, StreamError> {
        let message = self.acc.finish().map_err(StreamError::Incomplete)?;
        let message = serde_json::to_value(&message).unwrap_or(Value::Null);
        let mut blocks = Vec::new();
        let mut tool_uses = Vec::new();
        for value in message["content"].as_array().cloned().unwrap_or_default() {
            let kept = block(value)?;
            if let AssistantBlock::ToolUse { id, name, input } = &kept {
                tool_uses.push(ToolUse {
                    id: id.clone(),
                    name: name.clone(),
                    input: input.clone(),
                });
            }
            blocks.push(kept);
        }
        Ok(Finished {
            blocks,
            tool_uses,
            stop: message["stop_reason"]
                .as_str()
                .map_or(StopReason::Other, StopReason::parse),
            usage: Usage::from_anthropic(&message["usage"]),
        })
    }
}

/// What `usage` cost on `model`, or `None` when a price it needs is missing
/// (show "n/a", never a guessed or $0.00 figure). Cache reads default to the
/// input price (they cost less); cache writes cost more than input, so with
/// no cache-write price any cache write makes the cost unknown.
pub fn cost_usd(model: &ModelSpec, usage: &Usage) -> Option<f64> {
    let input = model.price_input_per_mtok?;
    let output = model.price_output_per_mtok?;
    let read = model.price_cache_read_per_mtok.unwrap_or(input);
    let write = match (model.price_cache_write_per_mtok, usage.cache_write_tokens) {
        (Some(price), _) => price,
        (None, 0) => 0.0,
        (None, _) => return None,
    };
    let tokens = |n: u64| n as f64;
    Some(
        (tokens(usage.input_tokens) * input
            + tokens(usage.output_tokens) * output
            + tokens(usage.cache_read_tokens) * read
            + tokens(usage.cache_write_tokens) * write)
            / 1_000_000.0,
    )
}
