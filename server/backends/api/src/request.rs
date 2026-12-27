//! An H7 turn as an Anthropic Messages request.

use crate::codes;
use anthropic::error::ParseJsonError;
use anthropic::types::messages::{
    Base64ImageSourceMediaType, ContentBlockParam, EffortLevel, ImageBlockParam,
    MessageCreateParams, MessageParam, OutputConfig, RedactedThinkingBlockParam,
    ThinkingBlockParam, ThinkingConfigAdaptive, ThinkingDisplayMode, Tool, ToolInputSchema,
    ToolResultBlockParam, ToolUseBlockParam,
};
use serde_json::Value;

/// One request: the conversation so far (from the thread's log) and how
/// to answer it.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiTurn {
    pub model: String,
    pub system: Option<String>,
    /// Oldest first; the first is the user's.
    pub messages: Vec<ApiMessage>,
    pub tools: Vec<ApiTool>,
    pub max_tokens: u32,
    pub effort: Effort,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ApiMessage {
    User(Vec<UserBlock>),
    Assistant(Vec<AssistantBlock>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum UserBlock {
    Text(String),
    /// Base64 bytes of a PNG, JPEG, GIF or WebP image.
    Image {
        media_type: String,
        data: String,
    },
    ToolResult {
        tool_use_id: String,
        content: String,
        is_error: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum AssistantBlock {
    Text(String),
    /// Passed back unchanged: the API needs earlier thinking blocks as sent.
    Thinking {
        thinking: String,
        signature: String,
    },
    /// A thinking block the API sent encrypted; passed back unchanged too.
    RedactedThinking {
        data: String,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    /// A server-tool block (`server_tool_use`, `*_tool_result`) or any
    /// block this build does not know, as the API sent it; sent back
    /// unchanged.
    Raw(Value),
}

/// A tool the model may call: a plugin tool or a built-in one.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiTool {
    pub name: String,
    pub description: String,
    /// A JSON Schema object.
    pub input_schema: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effort {
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

impl Effort {
    /// The effort named `name`, as the API spells it. The SDK's
    /// `EffortLevel` decides which names exist: a name this SDK does not
    /// know is `None`, since it could not be sent.
    pub fn parse(name: &str) -> Option<Effort> {
        Some(match EffortLevel::try_from(name).ok()? {
            EffortLevel::Low => Effort::Low,
            EffortLevel::Medium => Effort::Medium,
            EffortLevel::High => Effort::High,
            EffortLevel::XHigh => Effort::XHigh,
            EffortLevel::Max => Effort::Max,
            _ => return None,
        })
    }

    /// The SDK's level for this effort.
    pub fn level(self) -> EffortLevel {
        effort(self)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    #[error("the turn has no messages")]
    NoMessages,
    #[error("the first message of a turn must be the user's")]
    FirstNotUser,
    #[error("max_tokens must be above zero")]
    MaxTokens,
    /// A message with no blocks, or a text block with no text: the API
    /// refuses both.
    #[error("message {0} is empty or has an empty text block")]
    EmptyMessage(usize),
    #[error("image type {0} is not one the API takes (png, jpeg, gif, webp)")]
    ImageType(String),
    #[error("tool {name} has a bad input schema")]
    ToolSchema {
        name: String,
        #[source]
        source: ParseJsonError,
    },
    /// A kept `Raw` assistant block the SDK cannot take.
    #[error("a kept assistant block is not valid for the API")]
    Block {
        #[source]
        source: serde_json::Error,
    },
}

/// The next step comes from the error registry, which holds `BUILTIN`
/// unless a registry without it was installed.
impl h7_errors::Coded for BuildError {
    fn code(&self) -> h7_errors::Code {
        codes::typed::API_REQUEST
    }

    fn next_step(&self) -> Option<String> {
        h7_errors::global()
            .get(codes::typed::API_REQUEST)
            .map(|s| s.next.to_owned())
    }
}

/// The SDK request for `turn`. It holds no credential.
///
/// Send it with the SDK's streaming call (`create_stream`), as Plan 6B
/// does: the SDK refuses a non-streaming `create` with `max_tokens` above
/// 21,333 unless the call sets a timeout.
pub fn build(turn: &ApiTurn) -> Result<MessageCreateParams, BuildError> {
    if turn.max_tokens == 0 {
        return Err(BuildError::MaxTokens);
    }
    let mut messages = turn.messages.iter();
    for (index, message) in turn.messages.iter().enumerate() {
        if is_empty(message) {
            return Err(BuildError::EmptyMessage(index));
        }
    }
    let first = match messages.next() {
        Some(ApiMessage::User(blocks)) => user(blocks)?,
        Some(ApiMessage::Assistant(_)) => return Err(BuildError::FirstNotUser),
        None => return Err(BuildError::NoMessages),
    };
    let mut params =
        MessageCreateParams::new(turn.model.as_str(), [first], i64::from(turn.max_tokens))
            .thinking(ThinkingConfigAdaptive::new().display(ThinkingDisplayMode::Summarized))
            .output_config(OutputConfig::new().effort(effort(turn.effort)));
    if let Some(system) = &turn.system {
        params = params.system(system.as_str());
    }
    for message in messages {
        params = params.add_message(match message {
            ApiMessage::User(blocks) => user(blocks)?,
            ApiMessage::Assistant(blocks) => assistant(blocks)?,
        });
    }
    for tool in &turn.tools {
        let schema = ToolInputSchema::try_from(tool.input_schema.clone()).map_err(|source| {
            BuildError::ToolSchema {
                name: tool.name.clone(),
                source,
            }
        })?;
        params = params.add_tool(
            Tool::new(tool.name.as_str(), schema)
                .description(tool.description.as_str())
                .eager_input_streaming(true),
        );
    }
    Ok(params)
}

fn is_empty(message: &ApiMessage) -> bool {
    match message {
        ApiMessage::User(blocks) => {
            blocks.is_empty()
                || blocks
                    .iter()
                    .any(|block| matches!(block, UserBlock::Text(text) if text.is_empty()))
        }
        ApiMessage::Assistant(blocks) => {
            blocks.is_empty()
                || blocks
                    .iter()
                    .any(|block| matches!(block, AssistantBlock::Text(text) if text.is_empty()))
        }
    }
}

/// A user message; tool results first, as the API requires.
fn user(blocks: &[UserBlock]) -> Result<MessageParam, BuildError> {
    let (results, rest): (Vec<&UserBlock>, Vec<&UserBlock>) = blocks
        .iter()
        .partition(|block| matches!(block, UserBlock::ToolResult { .. }));
    let mut content: Vec<ContentBlockParam> = Vec::with_capacity(blocks.len());
    for block in results.into_iter().chain(rest) {
        content.push(match block {
            UserBlock::Text(text) => ContentBlockParam::text(text.as_str()),
            UserBlock::Image { media_type, data } => {
                ImageBlockParam::from_base64(data.as_str(), media(media_type)?).into()
            }
            UserBlock::ToolResult {
                tool_use_id,
                content,
                is_error,
            } => ToolResultBlockParam::new(tool_use_id.as_str())
                .content(content.as_str())
                .is_error(*is_error)
                .into(),
        });
    }
    Ok(MessageParam::user(content))
}

fn assistant(blocks: &[AssistantBlock]) -> Result<MessageParam, BuildError> {
    let content = blocks
        .iter()
        .map(|block| {
            Ok(match block {
                AssistantBlock::Text(text) => ContentBlockParam::text(text.as_str()),
                AssistantBlock::Thinking {
                    thinking,
                    signature,
                } => ThinkingBlockParam::builder()
                    .signature(signature.as_str())
                    .thinking(thinking.as_str())
                    .build()
                    .into(),
                AssistantBlock::RedactedThinking { data } => {
                    RedactedThinkingBlockParam::new(data.as_str()).into()
                }
                AssistantBlock::ToolUse { id, name, input } => ToolUseBlockParam::builder()
                    .id(id.as_str())
                    .name(name.as_str())
                    .input(input.clone())
                    .build()
                    .into(),
                AssistantBlock::Raw(block) => {
                    serde_json::from_value::<ContentBlockParam>(block.clone())
                        .map_err(|source| BuildError::Block { source })?
                }
            })
        })
        .collect::<Result<Vec<ContentBlockParam>, BuildError>>()?;
    Ok(MessageParam::assistant(content))
}

fn media(media_type: &str) -> Result<Base64ImageSourceMediaType, BuildError> {
    Ok(match media_type {
        "image/png" => Base64ImageSourceMediaType::Png,
        "image/jpeg" => Base64ImageSourceMediaType::Jpeg,
        "image/gif" => Base64ImageSourceMediaType::Gif,
        "image/webp" => Base64ImageSourceMediaType::WebP,
        other => return Err(BuildError::ImageType(other.to_owned())),
    })
}

fn effort(effort: Effort) -> EffortLevel {
    match effort {
        Effort::Low => EffortLevel::Low,
        Effort::Medium => EffortLevel::Medium,
        Effort::High => EffortLevel::High,
        Effort::XHigh => EffortLevel::XHigh,
        Effort::Max => EffortLevel::Max,
    }
}
