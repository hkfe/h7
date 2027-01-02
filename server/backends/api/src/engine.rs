//! An API agent's turns: requests through the rate gate, retries, the tool
//! loop, and the conversation it keeps (spec 7.2, API backend).
//!
//! One spawned task owns the conversation. Inputs reach it over a control
//! channel, each with a reply. Interrupts travel on a watch counter so they
//! never queue behind inputs; `stop` also raises a flag so queued messages do
//! not start new turns once the engine is stopping.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use h7_backend_contract::{
    Approval, BackendEvent, BackendManifest, EventBody, Image, ModelSpec, TurnStatus, Usage,
    codes as contract_codes,
};
use h7_backend_runtime::rate::{RateGate, RateKey};
use h7_backend_runtime::{
    BoxFuture, DriverError, Engine, EngineError, Input, Observed, RunEnd, SessionEvent,
    SessionStart, codes,
};
use h7_errors::{H7Error, codes as codes_h7};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::ApiBackend;
use crate::codes as api_codes;
use crate::plugin::{self, PluginToolSource, wire_name};
use crate::request::{ApiMessage, ApiTool, ApiTurn, AssistantBlock, Effort, UserBlock, build};
use crate::stream::{Finished, StopReason, StreamMapper, ToolUse, cost_usd};
use crate::transport::{HttpError, open_stream};

/// The most JSON the conversation may take in warm state.
pub const HISTORY_BUDGET: usize = 786_432;

const IMAGE_LEFT_OUT: &str = "[an image was here; it was left out of this thread's warm state]";
const TRIMMED: &str = "the oldest part of this conversation was left out of its warm state; the thread log keeps all of it";
const TOOL_INTERRUPTED: &str = "the user interrupted this tool call";

#[derive(Clone, Debug)]
pub struct ApiConfig {
    pub model: String,
    pub account: String,
    pub effort: Effort,
    pub max_tokens: u32,
    pub system: Option<String>,
    pub tools: Vec<ApiTool>,
    /// The thread's plugin tools, which H7 runs itself and gates each call
    /// of (plugin API v3 14.1). H7's own agent tools should come in the
    /// same list under the name `h7` (`h7.context_fetch`, 23.3, offered as
    /// `h7_context_fetch`), but h7-server builds no such list yet. The
    /// adapter that builds it must hold the thread and list with the MCP
    /// source's `list_for`: [`PluginToolSource::list`] names no thread, so
    /// the context tools would name no source. `None` offers none.
    pub plugins: Option<Arc<dyn PluginToolSource>>,
    pub retries: u32,
    pub backoff: Duration,
    pub channel: usize,
}

impl ApiConfig {
    pub fn new(
        backend: &ApiBackend,
        model: impl Into<String>,
        account: impl Into<String>,
    ) -> ApiConfig {
        ApiConfig {
            model: model.into(),
            account: account.into(),
            effort: backend.default_effort(),
            max_tokens: backend.default_max_tokens(),
            system: None,
            tools: Vec::new(),
            plugins: None,
            retries: 4,
            backoff: Duration::from_secs(1),
            channel: 1024,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("the API backend has no model {0}")]
    UnknownModel(String),
    #[error("the input schema of tool {name} is not valid")]
    Tool {
        name: String,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("the saved conversation is not valid")]
    History(#[source] serde_json::Error),
}

impl ApiError {
    pub fn code(&self) -> &'static str {
        contract_codes::MANIFEST
    }
}

// The conversation as stored in warm state: this crate's own shape, apart
// from the SDK's types.
#[derive(Serialize, Deserialize)]
#[serde(tag = "role", content = "content", rename_all = "snake_case")]
enum StoredMessage {
    User(Vec<StoredUser>),
    Assistant(Vec<StoredAssistant>),
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum StoredUser {
    Text {
        text: String,
    },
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

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum StoredAssistant {
    Text {
        text: String,
    },
    Thinking {
        thinking: String,
        signature: String,
    },
    RedactedThinking {
        data: String,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    Raw {
        block: Value,
    },
}

fn store_user(b: &UserBlock) -> StoredUser {
    match b.clone() {
        UserBlock::Text(text) => StoredUser::Text { text },
        UserBlock::Image { media_type, data } => StoredUser::Image { media_type, data },
        UserBlock::ToolResult {
            tool_use_id,
            content,
            is_error,
        } => StoredUser::ToolResult {
            tool_use_id,
            content,
            is_error,
        },
    }
}

fn store_assistant(b: &AssistantBlock) -> StoredAssistant {
    match b.clone() {
        AssistantBlock::Text(text) => StoredAssistant::Text { text },
        AssistantBlock::Thinking {
            thinking,
            signature,
        } => StoredAssistant::Thinking {
            thinking,
            signature,
        },
        AssistantBlock::RedactedThinking { data } => StoredAssistant::RedactedThinking { data },
        AssistantBlock::ToolUse { id, name, input } => StoredAssistant::ToolUse { id, name, input },
        AssistantBlock::Raw(block) => StoredAssistant::Raw { block },
    }
}

fn store(message: &ApiMessage) -> StoredMessage {
    match message {
        ApiMessage::User(blocks) => StoredMessage::User(blocks.iter().map(store_user).collect()),
        ApiMessage::Assistant(blocks) => {
            StoredMessage::Assistant(blocks.iter().map(store_assistant).collect())
        }
    }
}

pub fn history_to_json(messages: &[ApiMessage]) -> Value {
    let stored: Vec<StoredMessage> = messages.iter().map(store).collect();
    serde_json::to_value(stored).unwrap_or(Value::Null)
}

pub fn history_from_json(value: &Value) -> Result<Vec<ApiMessage>, serde_json::Error> {
    let stored: Vec<StoredMessage> = serde_json::from_value(value.clone())?;
    Ok(stored
        .into_iter()
        .map(|m| match m {
            StoredMessage::User(blocks) => ApiMessage::User(
                blocks
                    .into_iter()
                    .map(|b| match b {
                        StoredUser::Text { text } => UserBlock::Text(text),
                        StoredUser::Image { media_type, data } => {
                            UserBlock::Image { media_type, data }
                        }
                        StoredUser::ToolResult {
                            tool_use_id,
                            content,
                            is_error,
                        } => UserBlock::ToolResult {
                            tool_use_id,
                            content,
                            is_error,
                        },
                    })
                    .collect(),
            ),
            StoredMessage::Assistant(blocks) => ApiMessage::Assistant(
                blocks
                    .into_iter()
                    .map(|b| match b {
                        StoredAssistant::Text { text } => AssistantBlock::Text(text),
                        StoredAssistant::Thinking {
                            thinking,
                            signature,
                        } => AssistantBlock::Thinking {
                            thinking,
                            signature,
                        },
                        StoredAssistant::RedactedThinking { data } => {
                            AssistantBlock::RedactedThinking { data }
                        }
                        StoredAssistant::ToolUse { id, name, input } => {
                            AssistantBlock::ToolUse { id, name, input }
                        }
                        StoredAssistant::Raw { block } => AssistantBlock::Raw(block),
                    })
                    .collect(),
            ),
        })
        .collect())
}

/// The JSON size of one message as an element of the stored array.
fn message_size(message: &ApiMessage) -> usize {
    serde_json::to_vec(&store(message)).map_or(usize::MAX / 4, |b| b.len())
}

/// The JSON size of a stored array of `count` elements totalling `total`.
fn array_size(total: usize, count: usize) -> usize {
    total
        .saturating_add(count.saturating_sub(1))
        .saturating_add(2)
}

/// A plain user message (not tool results): where an exchange starts.
fn starts_exchange(message: &ApiMessage) -> bool {
    matches!(message, ApiMessage::User(blocks) if !blocks.iter().any(|b| matches!(b, UserBlock::ToolResult { .. })))
}

fn without_images(message: &ApiMessage) -> ApiMessage {
    match message {
        ApiMessage::User(blocks) => ApiMessage::User(
            blocks
                .iter()
                .map(|b| match b {
                    UserBlock::Image { .. } => UserBlock::Text(IMAGE_LEFT_OUT.to_owned()),
                    other => other.clone(),
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

/// `messages` within `budget` bytes of JSON: images replaced first, then the
/// oldest whole exchanges left out, keeping at least the last one (which may
/// alone be over budget). `true` when something was left out.
pub fn trim_history(messages: &[ApiMessage], budget: usize) -> (Vec<ApiMessage>, bool) {
    let sizes: Vec<usize> = messages.iter().map(message_size).collect();
    let total: usize = sizes.iter().fold(0, |a, s| a.saturating_add(*s));
    if array_size(total, messages.len()) <= budget {
        return (messages.to_vec(), false);
    }
    let mut kept: Vec<ApiMessage> = messages.iter().map(without_images).collect();
    let sizes: Vec<usize> = kept.iter().map(message_size).collect();
    let mut total: usize = sizes.iter().fold(0, |a, s| a.saturating_add(*s));
    let mut first = 0;
    while array_size(total, kept.len() - first) > budget {
        let Some(next) = kept[first + 1..]
            .iter()
            .position(starts_exchange)
            .map(|i| first + 1 + i)
        else {
            break;
        };
        total = sizes[first..next]
            .iter()
            .fold(total, |a, s| a.saturating_sub(*s));
        first = next;
    }
    kept.drain(..first);
    (kept, true)
}

enum Ctl {
    Input(Input, oneshot::Sender<Result<(), DriverError>>),
    Stop,
}

pub struct ApiEngine {
    ctl: mpsc::Sender<Ctl>,
    interrupt: watch::Sender<u64>,
    stopping: Arc<AtomicBool>,
    model: watch::Receiver<String>,
    done: oneshot::Receiver<RunEnd>,
    task: JoinHandle<()>,
}

impl ApiEngine {
    /// Starts the engine's task. Must be called inside a tokio runtime.
    pub fn spawn(
        config: ApiConfig,
        manifest: &BackendManifest,
        client: anthropic::Client,
        gate: Arc<RateGate>,
        history: Option<&Value>,
    ) -> Result<(ApiEngine, mpsc::Receiver<SessionEvent>), ApiError> {
        let model = manifest
            .model(&config.model)
            .cloned()
            .ok_or_else(|| ApiError::UnknownModel(config.model.clone()))?;
        let mut schemas = BTreeMap::new();
        for tool in &config.tools {
            let validator =
                jsonschema::validator_for(&tool.input_schema).map_err(|e| ApiError::Tool {
                    name: tool.name.clone(),
                    source: Box::new(e),
                })?;
            schemas.insert(tool.name.clone(), validator);
        }
        let messages = match history {
            Some(value) => history_from_json(value).map_err(ApiError::History)?,
            None => Vec::new(),
        };
        let (events_tx, events_rx) = mpsc::channel(config.channel.max(1));
        let (ctl_tx, ctl_rx) = mpsc::channel(64);
        let (interrupt_tx, interrupt_rx) = watch::channel(0u64);
        let (model_tx, model_rx) = watch::channel(config.model.clone());
        let (done_tx, done_rx) = oneshot::channel();
        let stopping = Arc::new(AtomicBool::new(false));
        let mut start = SessionStart::new("api", "/");
        start.model = Some(config.model.clone());
        let run = ApiRun {
            rate_key: RateKey::new(config.account.clone(), config.model.clone()),
            observed: Observed::new(&start),
            plugins: config.plugins.clone(),
            config,
            models: manifest.models.clone(),
            model,
            model_name: model_tx,
            schemas,
            plugin_tools: BTreeMap::new(),
            client,
            gate,
            messages,
            events: events_tx,
            interrupt: interrupt_rx,
            stopping: stopping.clone(),
            queued: VecDeque::new(),
        };
        let task = tokio::spawn(async move {
            let end = run.run(ctl_rx).await;
            let _ = done_tx.send(end);
        });
        let engine = ApiEngine {
            ctl: ctl_tx,
            interrupt: interrupt_tx,
            stopping,
            model: model_rx,
            done: done_rx,
            task,
        };
        Ok((engine, events_rx))
    }
}

impl Engine for ApiEngine {
    fn send(&self, input: Input) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async move {
            if matches!(input, Input::Interrupt) {
                self.interrupt.send_modify(|n| *n += 1);
                return Ok(());
            }
            let (tx, rx) = oneshot::channel();
            self.ctl
                .send(Ctl::Input(input, tx))
                .await
                .map_err(|_| EngineError::Gone)?;
            rx.await
                .map_err(|_| EngineError::Gone)?
                .map_err(EngineError::Driver)
        })
    }

    fn stop(self: Box<Self>, grace: Duration) -> BoxFuture<'static, RunEnd> {
        let ApiEngine {
            ctl,
            interrupt,
            stopping,
            model,
            done,
            task,
        } = *self;
        Box::pin(async move {
            // The flag first: a turn that sees the interrupt also sees it.
            stopping.store(true, Ordering::SeqCst);
            interrupt.send_modify(|n| *n += 1);
            let ended = tokio::time::timeout(grace, async move {
                let _ = ctl.send(Ctl::Stop).await;
                done.await
            })
            .await;
            match ended {
                Ok(Ok(end)) => end,
                // The task did not end in time (its events were not drained)
                // or is gone: the thread log stays the source of truth.
                _ => {
                    task.abort();
                    RunEnd {
                        model: Some(model.borrow().clone()),
                        ..RunEnd::default()
                    }
                }
            }
        })
    }
}

/// How one request attempt ended.
enum Attempt {
    /// The finished message and the tool calls held back until checked.
    Done(Finished, Vec<BackendEvent>),
    Retry {
        wait: Option<Duration>,
        code: &'static str,
        why: String,
    },
    Failed(&'static str, String),
    Interrupted,
}

/// How the turn ended.
struct TurnEnd {
    status: TurnStatus,
}

impl TurnEnd {
    fn new(status: TurnStatus) -> TurnEnd {
        TurnEnd { status }
    }
}

/// A plugin tool offered this turn, by the name the model sees.
struct Offered {
    /// `<plugin>.<tool>`.
    h7: String,
    tool: ApiTool,
    schema: jsonschema::Validator,
}

struct ApiRun {
    config: ApiConfig,
    models: Vec<ModelSpec>,
    model: ModelSpec,
    model_name: watch::Sender<String>,
    schemas: BTreeMap<String, jsonschema::Validator>,
    plugins: Option<Arc<dyn PluginToolSource>>,
    /// This turn's plugin tools, by `<plugin>_<tool>`.
    plugin_tools: BTreeMap<String, Offered>,
    client: anthropic::Client,
    gate: Arc<RateGate>,
    rate_key: RateKey,
    messages: Vec<ApiMessage>,
    events: mpsc::Sender<SessionEvent>,
    interrupt: watch::Receiver<u64>,
    stopping: Arc<AtomicBool>,
    observed: Observed,
    queued: VecDeque<Vec<UserBlock>>,
}

fn usage_add(total: &mut Usage, more: &Usage) {
    total.input_tokens += more.input_tokens;
    total.output_tokens += more.output_tokens;
    total.cache_read_tokens += more.cache_read_tokens;
    total.cache_write_tokens += more.cache_write_tokens;
    total.raw = more.raw.clone();
}

/// The assistant blocks worth keeping: an empty text block would make every
/// later request fail (`build` refuses it).
fn kept_blocks(blocks: Vec<AssistantBlock>) -> Vec<AssistantBlock> {
    blocks
        .into_iter()
        .filter(|b| !matches!(b, AssistantBlock::Text(t) if t.is_empty()))
        .collect()
}

fn user_blocks(text: String, images: Vec<Image>) -> Vec<UserBlock> {
    let mut blocks: Vec<UserBlock> = images
        .into_iter()
        .map(|i| UserBlock::Image {
            media_type: i.media_type,
            data: i.data,
        })
        .collect();
    if !text.is_empty() || blocks.is_empty() {
        blocks.push(UserBlock::Text(text));
    }
    blocks
}

impl ApiRun {
    async fn emit(&mut self, body: EventBody) {
        self.emit_event(BackendEvent::main(body)).await;
    }

    async fn emit_event(&mut self, event: BackendEvent) {
        self.observed.observe(&event);
        let _ = self.events.send(SessionEvent::Backend(event)).await;
    }

    fn stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    async fn run(mut self, mut ctl: mpsc::Receiver<Ctl>) -> RunEnd {
        while !self.stopping() {
            if let Some(blocks) = self.queued.pop_front() {
                self.messages.push(ApiMessage::User(blocks));
                if self.turn(&mut ctl).await {
                    break;
                }
                continue;
            }
            match ctl.recv().await {
                Some(Ctl::Input(input, reply)) => {
                    let result = self.idle_input(input).await;
                    let _ = reply.send(result);
                }
                Some(Ctl::Stop) | None => break,
            }
        }
        let (kept, trimmed) = trim_history(&self.messages, HISTORY_BUDGET);
        if trimmed {
            self.emit(EventBody::notice(TRIMMED.to_owned())).await;
        }
        self.observed.run_end(Some(history_to_json(&kept)))
    }

    /// An input outside a tool wait.
    async fn idle_input(&mut self, input: Input) -> Result<(), DriverError> {
        match input {
            Input::User { text, images } => {
                if text.is_empty() && images.is_empty() {
                    return Err(DriverError::Setting {
                        name: "text".into(),
                        why: "empty message".into(),
                    });
                }
                self.queued.push_back(user_blocks(text, images));
                Ok(())
            }
            Input::SetModel { model } => {
                let Some(spec) = self.models.iter().find(|m| m.id == model).cloned() else {
                    return Err(DriverError::Setting {
                        name: "model".into(),
                        why: format!("the API backend has no model {model}"),
                    });
                };
                self.model = spec;
                self.config.model = model.clone();
                self.rate_key = RateKey::new(self.config.account.clone(), model.clone());
                self.model_name.send_replace(model.clone());
                self.emit(EventBody::ModelChanged { model }).await;
                Ok(())
            }
            Input::SetEffort { effort } => {
                let parsed = Effort::parse(&effort).ok_or_else(|| DriverError::Setting {
                    name: "effort".into(),
                    why: format!("no effort {effort}"),
                })?;
                if !self.model.efforts.is_empty() && !self.model.efforts.contains(&effort) {
                    return Err(DriverError::Setting {
                        name: "effort".into(),
                        why: format!("{} has no effort {effort}", self.model.id),
                    });
                }
                self.config.effort = parsed;
                Ok(())
            }
            Input::ToolResult { id, .. } => Err(DriverError::NoRequest(id)),
            Input::SetMode { .. } => Err(DriverError::Unsupported(
                "modes (H7's gate decides for the API backend)",
            )),
            Input::Approval { request_id, .. }
            | Input::Answer { request_id, .. }
            | Input::Precheck { request_id, .. } => Err(DriverError::NoRequest(request_id)),
            Input::Interrupt => Ok(()),
        }
    }

    /// Runs one turn; `true` when the engine was told to stop.
    async fn turn(&mut self, ctl: &mut mpsc::Receiver<Ctl>) -> bool {
        self.interrupt.borrow_and_update();
        // `stop` sets the flag before it interrupts: an interrupt swallowed
        // just now is seen here.
        if self.stopping() {
            return true;
        }
        self.emit(EventBody::TurnStarted).await;
        self.offer_plugin_tools().await;
        let started = Instant::now();
        let mut total = Usage::default();
        let mut context = 0;
        let mut stop = false;
        let end = loop {
            let (finished, held) = match self.request().await {
                Ok(done) => done,
                Err(end) => break end,
            };
            usage_add(&mut total, &finished.usage);
            context = finished.usage.input_tokens
                + finished.usage.cache_read_tokens
                + finished.usage.cache_write_tokens;
            self.emit(EventBody::Usage {
                output_tokens: finished.usage.output_tokens,
            })
            .await;
            let blocks = kept_blocks(finished.blocks);
            if !blocks.is_empty() {
                self.messages.push(ApiMessage::Assistant(blocks));
            }
            // Held tool calls are checked first when the model waits for
            // their results; otherwise they are shown as they are, a plugin
            // tool by its H7 name.
            let held = if finished.stop == StopReason::ToolUse {
                held
            } else {
                for mut event in held {
                    if let EventBody::ToolCall { name, .. } = &mut event.body
                        && let Some(offered) = self.plugin_tools.get(name.as_str())
                    {
                        name.clone_from(&offered.h7);
                    }
                    self.emit_event(event).await;
                }
                Vec::new()
            };
            match finished.stop {
                StopReason::ToolUse => {
                    let (results, ended) = self.tool_results(&finished.tool_uses, held, ctl).await;
                    if !results.is_empty() {
                        self.messages.push(ApiMessage::User(results));
                    }
                    if let Some((end, stopped)) = ended {
                        stop = stopped;
                        break end;
                    }
                }
                StopReason::PauseTurn => {}
                StopReason::Refusal => {
                    let text = "the model declined to continue this reply".to_owned();
                    self.emit(EventBody::warn(contract_codes::TURN_STOPPED, text))
                        .await;
                    break TurnEnd::new(TurnStatus::Completed);
                }
                StopReason::MaxTokens => {
                    let text = format!(
                        "the reply reached max_tokens ({}): raise max_tokens in the API backend's settings",
                        self.config.max_tokens
                    );
                    self.emit(EventBody::warn(contract_codes::TURN_STOPPED, text))
                        .await;
                    break TurnEnd::new(TurnStatus::Completed);
                }
                StopReason::EndTurn | StopReason::StopSequence | StopReason::Other => {
                    break TurnEnd::new(TurnStatus::Completed);
                }
            }
            if self.stopping() {
                stop = true;
                break TurnEnd::new(TurnStatus::Interrupted);
            }
        };
        let body = EventBody::TurnEnded {
            status: end.status,
            cost_usd: cost_usd(&self.model, &total),
            usage: total,
            context_tokens: context,
            context_window: self.model.context,
            duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        };
        self.emit(body).await;
        stop || self.stopping()
    }

    /// One request, retried while it may be: the finished message and its
    /// held tool calls, or how the turn ends.
    async fn request(&mut self) -> Result<(Finished, Vec<BackendEvent>), TurnEnd> {
        let turn = ApiTurn {
            model: self.config.model.clone(),
            system: self.config.system.clone(),
            messages: self.messages.clone(),
            tools: (self.config.tools.iter())
                .chain(self.plugin_tools.values().map(|o| &o.tool))
                .cloned()
                .collect(),
            max_tokens: self.config.max_tokens,
            effort: self.config.effort,
        };
        let params = match build(&turn) {
            Ok(params) => params,
            Err(e) => {
                self.emit(EventBody::error(
                    h7_errors::Coded::code(&e).as_str(),
                    e.to_string(),
                ))
                .await;
                return Err(TurnEnd::new(TurnStatus::Failed));
            }
        };
        let mut tries: u32 = 0;
        loop {
            let mut interrupt = self.interrupt.clone();
            let waited = tokio::select! {
                waited = self.gate.acquire(&self.rate_key) => waited,
                _ = interrupt.changed() => return Err(TurnEnd::new(TurnStatus::Interrupted)),
            };
            if waited >= Duration::from_secs(1) {
                let text = format!(
                    "waited {} s for the rate limit of {}",
                    waited.as_secs(),
                    self.rate_key
                );
                self.emit(EventBody::notice(text)).await;
            }
            match self.attempt(params.clone()).await {
                Attempt::Done(finished, held) => return Ok((finished, held)),
                Attempt::Interrupted => return Err(TurnEnd::new(TurnStatus::Interrupted)),
                Attempt::Retry { wait, why, .. } if tries < self.config.retries => {
                    tries += 1;
                    let wait = wait.unwrap_or_else(|| {
                        self.config
                            .backoff
                            .saturating_mul(2u32.saturating_pow(tries - 1))
                    });
                    let text = format!(
                        "{why}: retrying in {} ms (try {tries} of {})",
                        wait.as_millis(),
                        self.config.retries
                    );
                    self.emit(EventBody::notice(text)).await;
                    let mut interrupt = self.interrupt.clone();
                    tokio::select! {
                        _ = tokio::time::sleep(wait) => {}
                        _ = interrupt.changed() => return Err(TurnEnd::new(TurnStatus::Interrupted)),
                    }
                }
                Attempt::Retry { code, why, .. } => {
                    let text = format!("{why}; gave up after {} tries", tries + 1);
                    self.emit(EventBody::error(code, text)).await;
                    return Err(TurnEnd::new(TurnStatus::Failed));
                }
                Attempt::Failed(code, why) => {
                    self.emit(EventBody::error(code, why)).await;
                    return Err(TurnEnd::new(TurnStatus::Failed));
                }
            }
        }
    }

    async fn attempt(
        &mut self,
        params: anthropic::types::messages::MessageCreateParams,
    ) -> Attempt {
        let mut interrupt = self.interrupt.clone();
        let opened = tokio::select! {
            result = open_stream(&self.client, params) => result,
            _ = interrupt.changed() => return Attempt::Interrupted,
        };
        let mut stream = match opened {
            Ok(stream) => stream,
            Err(e) if e.retryable() => {
                return Attempt::Retry {
                    wait: e.retry_after(),
                    code: e.code(),
                    why: describe(&e),
                };
            }
            Err(e) => return Attempt::Failed(e.code(), describe(&e)),
        };
        let mut mapper = StreamMapper::new();
        let mut reported = false;
        let mut held = Vec::new();
        loop {
            let item = tokio::select! {
                item = stream.next() => item,
                _ = interrupt.changed() => return Attempt::Interrupted,
            };
            match item {
                None => {
                    return match mapper.finish() {
                        Ok(finished) => Attempt::Done(finished, held),
                        // Ended early with nothing shown: try again, but a
                        // stream that keeps ending early fails the turn.
                        Err(e) if !reported => Attempt::Retry {
                            wait: None,
                            code: e.code(),
                            why: e.to_string(),
                        },
                        Err(e) => Attempt::Failed(e.code(), e.to_string()),
                    };
                }
                Some(Ok(event)) => match mapper.event(&event) {
                    Ok(events) => {
                        for event in events {
                            reported = true;
                            if matches!(event.body, EventBody::ToolCall { .. }) {
                                held.push(event);
                            } else {
                                self.emit_event(event).await;
                            }
                        }
                    }
                    Err(e) => return Attempt::Failed(e.code(), e.to_string()),
                },
                Some(Err(e)) if !reported && (e.retryable() || e.timed_out()) => {
                    return Attempt::Retry {
                        wait: e.retry_after(),
                        code: e.code(),
                        why: describe(&e),
                    };
                }
                Some(Err(e)) if e.timed_out() => {
                    return Attempt::Failed(
                        codes::STALLED,
                        "the API stopped sending in the middle of a reply".to_owned(),
                    );
                }
                Some(Err(e)) => return Attempt::Failed(e.code(), describe(&e)),
            }
        }
    }

    /// Reads the thread's plugin tools again for this turn (plugin API v3
    /// 14.1). A tool the Messages API cannot name, one with a schema that
    /// does not compile, or one whose name a built-in tool holds is left
    /// out with a warning. When the list cannot be read, the turn offers
    /// none.
    async fn offer_plugin_tools(&mut self) {
        self.plugin_tools.clear();
        let Some(plugins) = self.plugins.clone() else {
            return;
        };
        let mut interrupt = self.interrupt.clone();
        let listed = tokio::select! {
            listed = plugins.list() => listed,
            // The request that follows sees the interrupt too.
            _ = interrupt.changed() => return,
        };
        let tools = match listed {
            Ok(tools) => tools,
            Err(e) => {
                let text = format!("plugin tools are left out of this turn: {}", e.message());
                self.emit(EventBody::warn(e.code_text(), text)).await;
                return;
            }
        };
        for tool in tools {
            let why = match wire_name(&tool.name) {
                None => Some("the API cannot name it".to_owned()),
                Some(wire) if self.schemas.contains_key(&wire) => {
                    Some(format!("a built-in tool is named {wire}"))
                }
                Some(wire) => match jsonschema::validator_for(&tool.input_schema) {
                    Ok(schema) => {
                        let offered = Offered {
                            h7: tool.name.clone(),
                            tool: ApiTool {
                                name: wire.clone(),
                                ..tool.clone()
                            },
                            schema,
                        };
                        self.plugin_tools.insert(wire, offered);
                        None
                    }
                    Err(e) => Some(format!("its input schema is not valid: {e}")),
                },
            };
            if let Some(why) = why {
                let text = format!("plugin tool {} is left out: {why}", tool.name);
                let code = codes_h7::TOOLS_BAD_TOOL;
                self.emit(EventBody::warn(code.as_str(), text)).await;
            }
        }
    }

    /// Why `input` does not fit `validator`, or `None` when it does.
    fn refused(validator: &jsonschema::Validator, input: &Value) -> Option<String> {
        (!validator.is_valid(input)).then(|| {
            let errors: Vec<String> = validator
                .iter_errors(input)
                .map(|e| e.to_string())
                .collect();
            errors.join("; ")
        })
    }

    /// The results of the turn's tool calls in the order the model made
    /// them: invalid inputs answered at once, plugin tools run by H7 once
    /// the gate allows them, the rest from `Input::ToolResult`. When the
    /// wait ends early (interrupt or stop) the calls still open get an
    /// error result, so every call keeps a result, and the second value
    /// says how the turn ends and whether to stop.
    async fn tool_results(
        &mut self,
        calls: &[ToolUse],
        held: Vec<BackendEvent>,
        ctl: &mut mpsc::Receiver<Ctl>,
    ) -> (Vec<UserBlock>, Option<(TurnEnd, bool)>) {
        let mut results: BTreeMap<String, UserBlock> = BTreeMap::new();
        let mut waiting: Vec<String> = Vec::new();
        // Plugin calls waiting for the gate: call id to (H7 name, input).
        let mut asking: BTreeMap<String, (String, Value)> = BTreeMap::new();
        for call in calls {
            let invalid = match (
                self.plugin_tools.get(&call.name),
                self.schemas.get(&call.name),
            ) {
                (Some(offered), _) => Self::refused(&offered.schema, &call.input),
                (None, Some(validator)) => Self::refused(validator, &call.input),
                (None, None) => Some(format!("there is no tool {}", call.name)),
            };
            match invalid {
                Some(why) => {
                    // A plugin tool goes by its H7 name, not the wire name.
                    let shown = match self.plugin_tools.get(&call.name) {
                        Some(offered) => offered.h7.as_str(),
                        None => call.name.as_str(),
                    };
                    let text = format!(
                        "{shown} ({}) was called with input its schema refuses: {why}",
                        call.id
                    );
                    self.emit(EventBody::warn(api_codes::API_TOOL_INPUT, text))
                        .await;
                    results.insert(
                        call.id.clone(),
                        UserBlock::ToolResult {
                            tool_use_id: call.id.clone(),
                            content: format!("Invalid input: {why}"),
                            is_error: true,
                        },
                    );
                }
                None => match self.plugin_tools.get(&call.name) {
                    Some(offered) => {
                        asking.insert(call.id.clone(), (offered.h7.clone(), call.input.clone()));
                    }
                    None => waiting.push(call.id.clone()),
                },
            }
        }
        // Only checked calls reach the thread, plugin calls by their H7
        // name, each followed by its approval request.
        for mut event in held {
            let EventBody::ToolCall { id, name, input } = &mut event.body else {
                continue;
            };
            if let Some((h7, _)) = asking.get(id.as_str()) {
                name.clone_from(h7);
                let ask = EventBody::ApprovalNeeded {
                    request_id: id.clone(),
                    tool: h7.clone(),
                    input: input.clone(),
                    tool_use_id: Some(id.clone()),
                };
                self.emit_event(event).await;
                self.emit(ask).await;
            } else if waiting.contains(id) {
                self.emit_event(event).await;
            }
        }
        let mut interrupt = self.interrupt.clone();
        let mut ended = None;
        // Inputs that came while a plugin tool ran, answered in order.
        let mut pending: VecDeque<Ctl> = VecDeque::new();
        while results.len() < calls.len() {
            let msg = match pending.pop_front() {
                Some(msg) => Some(msg),
                None => tokio::select! {
                    msg = ctl.recv() => msg,
                    _ = interrupt.changed() => {
                        ended = Some((TurnEnd::new(TurnStatus::Interrupted), self.stopping()));
                        break;
                    }
                },
            };
            match msg {
                None | Some(Ctl::Stop) => {
                    ended = Some((TurnEnd::new(TurnStatus::Interrupted), true));
                    break;
                }
                Some(Ctl::Input(
                    Input::ToolResult {
                        id,
                        output,
                        is_error,
                    },
                    reply,
                )) => {
                    if waiting.contains(&id) && !results.contains_key(&id) {
                        results.insert(
                            id.clone(),
                            UserBlock::ToolResult {
                                tool_use_id: id,
                                content: output,
                                is_error,
                            },
                        );
                        let _ = reply.send(Ok(()));
                    } else {
                        let _ = reply.send(Err(DriverError::NoRequest(id)));
                    }
                }
                Some(Ctl::Input(
                    Input::Approval {
                        request_id,
                        approval,
                        ..
                    },
                    reply,
                )) if asking.contains_key(&request_id) => {
                    let _ = reply.send(Ok(()));
                    let Some((h7, input)) = asking.remove(&request_id) else {
                        continue;
                    };
                    let ran =
                        self.run_plugin_tool(&request_id, &h7, input, approval, ctl, &mut pending);
                    let (content, is_error) = match ran.await {
                        Ok(done) => done,
                        Err(stop) => {
                            ended = Some((TurnEnd::new(TurnStatus::Interrupted), stop));
                            break;
                        }
                    };
                    let body = EventBody::ToolResult {
                        id: request_id.clone(),
                        output: content.clone(),
                        is_error,
                    };
                    self.emit(body).await;
                    let block = UserBlock::ToolResult {
                        tool_use_id: request_id.clone(),
                        content,
                        is_error,
                    };
                    results.insert(request_id, block);
                }
                Some(Ctl::Input(other, reply)) => {
                    let result = self.idle_input(other).await;
                    let _ = reply.send(result);
                }
            }
        }
        // The wait ended early: inputs still held are answered as they
        // would be between turns.
        for msg in pending {
            if let Ctl::Input(input, reply) = msg {
                let result = self.idle_input(input).await;
                let _ = reply.send(result);
            }
        }
        let blocks = calls
            .iter()
            .map(|c| {
                results
                    .remove(&c.id)
                    .unwrap_or_else(|| UserBlock::ToolResult {
                        tool_use_id: c.id.clone(),
                        content: TOOL_INTERRUPTED.to_owned(),
                        is_error: true,
                    })
            })
            .collect();
        (blocks, ended)
    }

    /// Runs plugin tool `h7` for call `id` as the gate decided: its output
    /// and whether it is an error, each error worded for the model by its
    /// class. `Err` when an interrupt, a stop or a closed channel ends the
    /// run, with whether to stop. Other inputs that come meanwhile go to
    /// `pending`.
    async fn run_plugin_tool(
        &mut self,
        id: &str,
        h7: &str,
        input: Value,
        approval: Approval,
        ctl: &mut mpsc::Receiver<Ctl>,
        pending: &mut VecDeque<Ctl>,
    ) -> Result<(String, bool), bool> {
        let input = match approval {
            Approval::Allow => input,
            Approval::AllowEdited(edited) => edited,
            Approval::Deny(why) => return Ok((plugin::denied(&why), true)),
        };
        // An edited input is checked again against the tool's schema.
        let wire = wire_name(h7).unwrap_or_default();
        if let Some(why) =
            (self.plugin_tools.get(&wire)).and_then(|o| Self::refused(&o.schema, &input))
        {
            let text = format!("{h7} ({id}) was allowed with input its schema refuses: {why}");
            self.emit(EventBody::warn(api_codes::API_TOOL_INPUT, text))
                .await;
            return Ok((format!("Invalid input: {why}"), true));
        }
        let Some(plugins) = self.plugins.clone() else {
            let err = H7Error::new(
                codes_h7::TOOLS_FAILED,
                format!("{h7} has nothing to run it"),
            );
            return Ok((plugin::failed(&err), true));
        };
        let mut interrupt = self.interrupt.clone();
        let run = plugins.invoke(h7, &input);
        tokio::pin!(run);
        let ran = loop {
            tokio::select! {
                ran = &mut run => break ran,
                _ = interrupt.changed() => return Err(self.stopping()),
                msg = ctl.recv() => match msg {
                    None | Some(Ctl::Stop) => return Err(true),
                    Some(other) => pending.push_back(other),
                },
            }
        };
        Ok(match ran {
            Ok(done) => done,
            Err(e) => (plugin::failed(&e), true),
        })
    }
}

/// A failure's text for a notice: the error and its first cause.
fn describe(e: &HttpError) -> String {
    use std::error::Error;
    match e.source() {
        Some(cause) => format!("{e}: {cause}"),
        None => e.to_string(),
    }
}
