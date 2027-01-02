// @h7/client: the TypeScript client of H7 0.6.0.
export { Address, SCHEME } from "./address.js"
export { type Clock, realClock, type Timer } from "./clock.js"
export { codeSpec, currentCode, H7Error, type H7ErrorOptions, type Problem, type ProblemCarrier, problemOf, type ProblemWarnings, type SdkCode, serverText } from "./errors.js"
// Error codes (error codes spec 10.1): the generated table, how a client shows a problem, and the link sets.
export { CODES, Codes, type ErrorClass, type ErrorCode, type Fixer, type Link, RENAMED, RETIRED, type Retry, type Severity, type Show } from "./gen/errors.js"
export { ATTACH_FATAL, isCode, isFatal, isRetryable, present, type ProblemAction, type ProblemPresentation } from "./client/problems.js"
export { compareIds, idFromHex, idHex, MsgIdGen, NIL_ID, randomBytes, unixMs } from "./msgid.js"
export {
  ackFor,
  busyFor,
  busyRetryAfter,
  decodeEnvelope,
  encodeEnvelope,
  envelope,
  type Envelope,
  type Grant,
  isControl,
  type Kind,
  laneOf,
  PROTOWIRE_VERSION,
} from "./envelope.js"
export { encodeFrame, FrameReader } from "./frame.js"
export { AsyncQueue } from "./queue.js"
export { Signal } from "./signal.js"
export { type Conn, type ConnInfo, memPair, queueConn } from "./wire/conn.js"
export { DEFAULT_WIRE, type WireConfig, wireConfig } from "./wire/config.js"
export { dialWs, wsUrl } from "./wire/ws.js"
export { Dialer, type DialerOptions, type DialFn, FATAL_CODES, type LinkStatus, refusalText } from "./wire/dialer.js"
export { CLIENT_FEATURES, clientHello, type ExpectedServer, type Peer } from "./wire/handshake.js"
export { Capabilities, type CapsSource, LiveCapabilities, pluginCapabilities, PLUGINS_PATTERN } from "./client/caps.js"
export { newSeed, type Signer, signerFromSeed } from "./wire/keys.js"
export { BUSY_WAIT_MS, CLIENT_MAILBOX, fromServiceError, Rpc, type RpcOptions, serviceAddress, type StreamHandle } from "./client/rpc.js"
export { followEvent, RESUBSCRIBE_MS } from "./client/events.js"
export type { LogEntry } from "./gen/pb/log_entry_pb.js"
export { type ConnectOptions, H7Client, type PromptAnswer, SDK_VERSION } from "./client/client.js"
export { type LogBatchEvent, LogSub, SummarySub, TreeSub } from "./client/streams.js"
export {
  ACTIONS,
  type ActionId,
  type ActionInfo,
  actionCapability,
  actionInfo,
  availableActions,
  bindKeys,
  type CapabilitySet,
  isActionId,
  type KeyBindings,
  type KeyConflict,
} from "./client/actions.js"
// Client parity: warnings and tolerant readers (the client decides how to show a warning).
export * as read from "./client/tolerant.js"
export { type ClientWarning, type ClientWarningKind, pluginOf, Warnings } from "./client/warnings.js"
// State tree replica (Plan 12 Task 6).
export { type Changes, type Mark, markFromPb, markToPb, Replica, type ReplicaNode } from "./replica/replica.js"
export { generatedNodeTypes, type NodeType, NodeTypes } from "./replica/types.js"
export { fromPbValue, type Prop, toPbValue } from "./replica/value.js"
// Client parity: catalog selectors over the replica and Option decoding (the server owns every list).
export {
  type AccountEntry,
  type ActionConflict,
  type BoundAction,
  Catalog,
  type CommandFilter,
  decodeAction,
  type KeyPlace,
  type Keymap,
  keymap,
  keyReserved,
  type ModelEntry,
  modelIdOf,
  modelSegment,
  type ProviderEntry,
  reservedStart,
  type Selection,
  type SelectionLabels,
  settingId,
  settingKey,
  type Where,
} from "./client/catalog.js"
export { decodeCommand, type DecodedOption, decodeOption } from "./client/option.js"
export { type Action, ActionMode, ArgKind, type Choice, type Command, type CommandArg, type LayerValue, type Option, OptionKind, SettingLayer } from "./gen/pb/h7/svc/catalog_pb.js"
// Client parity: the generic Option form and choice list (non-drawing logic shared by every client).
export {
  type ChangeResult,
  type ChoiceResult,
  ChoiceList,
  type Choosable,
  type FormOption,
  knownOptionKind,
  listText,
  listValue,
  type ListChoice,
  type ModelLike,
  type OptionChange,
  OptionForm,
  type OptionFormOptions,
  optionEditable,
  type Refusal,
  saveSettings,
  type SelectCatalog,
  selectOptions,
  type SettingsCatalog,
} from "./client/form.js"
// Client parity: one choice picker for a thread option, a setting or the model (keys and drawing stay in the client).
export { OptionPick, type PickCatalog, type PickRequest, type PickResult, type PickSource, type PickTarget, PICK_OPTIONS, pickTargetFor } from "./client/pick.js"
// Prompts as Options, and answering them (client parity design section 3).
export { type AnswerResult, answerPrompt, openPrompts, PROMPT_OPEN, type PromptState, promptView } from "./client/prompt.js"
// Thread rename, pin and fork, and clearing a notice (the actions.*_thread and actions.clear_notice actions).
export { atAddress, clearNotice, type ForkOptions, forkThread, fullAddressOf, noticeIdOf, pinThread, renameThread } from "./client/threads.js"
// `@` sources in the composer (plugin API v3 23.3): the context service, and what the `@` word completes to.
export { attachFromContext, contextCalls, contextSources, fetchContext, searchContext } from "./client/context.js"
export { type AtSource, atSource, atWord, type ContextCalls, ContextComposer, findSource, type SearchState, sourceKey, type SourceRow } from "./model/compose.js"
export type { ContextItem, ContextSource } from "./gen/pb/h7/svc/context_pb.js"
// Plugin UI (spec 9.6): mounts and their trees by slot or thread, accents, and a person's input sent back.
export {
  type AccentView,
  accentOf,
  accents,
  type MountView,
  mountOf,
  mounts,
  mountsIn,
  mountsOn,
  sendUiEvent,
  UI_COMPONENTS,
  UI_SLOTS,
  type UiComponent,
  type UiEvent,
  type UiEventKind,
  uiFormOptions,
  type UiItemView,
  type UiMotion,
  uiNodeAt,
  type UiNodeView,
  type UiSeriesView,
  type UiShow,
  type UiSlot,
  type UiTone,
  uiTree,
} from "./client/ui.js"
// Intents (contract spec 5.6): one-shot requests to this window, its IntentSurface, and notes.
export {
  type AskGroup,
  ASK_PAGE_MAX,
  type AskPage,
  type AskPages,
  askChoiceMatches,
  askGroups,
  askProblem,
  type AskResult,
  commandReplyOf,
  type Declined,
  type Done,
  DONE,
  IntentHandler,
  type IntentHandlerOptions,
  type IntentSurface,
  loadAskPages,
  multiAnswer,
  NOTE_CAP,
  NOTE_MAX_TTL_MS,
  NOTE_TTL_MS,
  patternProblem,
  type PickerHost,
  PREVIEW_EVENT,
  SEEN_INTENTS,
  type Toast,
  ToastQueue,
} from "./client/intents.js"
// The replaceable picker (plugin API v3 9.3): a plugin draws pick and multi asks, the window answers.
export {
  askShown,
  PICKER_CLIENT,
  PICKER_DRAW_MS,
  PICKER_MOUNT,
  PICKER_SETTING,
  type PickerChoice,
  pickerChoice,
  type PickerEventKind,
  type PickerFault,
  type PickerFeed,
  pickerPlugin,
  ProvidedPicker,
  providerDraws,
} from "./model/picker.js"
// Presentation policy (contract spec 6.4): which mounts and toasts a window draws now.
export {
  forWindow,
  IDLE_SCREEN_MS,
  Presentation,
  type PresentationOptions,
  type PresentWindow,
  type ShownToast,
  shownNow,
  TOAST_SHOW_MS,
} from "./model/presentation.js"
// Command routing (contract spec 6.5): client-local commands, commands.run, and completion.
export {
  type CommandResult,
  CommandRouter,
  type CommandRouterOptions,
  type CompleteAsk,
  commandName,
  type Completion,
  isClientCommand,
  type PluginCompleter,
  pluginCompleter,
} from "./model/commands.js"
export { CLIENT_COMMANDS, type ClientCommand, RESERVED_KEYS } from "./gen/actions.js"
export {
  type Ask,
  type AskChoice,
  AskForm,
  AskWho,
  type Caller,
  CallerKind,
  type CommandReply,
  DeclineReason,
  type Intent,
  IntentKind,
  type Note,
  Outcome,
  type Reply,
  Tone,
  type View,
  ViewKind,
} from "./gen/pb/h7/svc/intents_pb.js"
// The thread view model (contract spec 6.4): threads, agents, transcript, queue and send, read from the replica and log streams.
export { THREAD_PATTERNS, type ThreadRow, type ThreadSelection, ThreadsModel, type ThreadUsage, type TreeSource, threadRow } from "./model/threads.js"
export { type AgentRow, AgentsModel, agentsPattern } from "./model/agents.js"
export { type PendingSend, summaryOf, type Todo, todosOf, type ToolViewRow, TranscriptReducer, type TranscriptRow } from "./model/transcript.js"
// Routes (routes spec 11): what runs a thread, labelled from the catalog, and the transcript's route rows in words.
export {
  backendLabel,
  fitsWindow,
  type RouteCatalog,
  loginOf,
  routeFromProp,
  routeLabel,
  routeOf,
  type RouteRef,
  routeRowText,
  sameRoute,
  SEED_FILL,
  SEED_RESERVE,
  seedBudget,
  tokensText,
  UNKNOWN_WINDOW,
} from "./model/routes.js"
export { type QueuedRow, QueueEdits, queueOf } from "./model/queue.js"
export { type Pack, packAnswer, type PackGroup, type PackItem, type PackItemKind, packKind, packOf } from "./model/pack.js"
export { SANDBOXED, type TrustCardLike, type TrustEntryLike, trustChecks, type TrustLine, trustLines } from "./model/trust.js"
export {
  type LayerCatalog,
  layerValue,
  originOf,
  resetRequest,
  saveThreadSettings,
  setRequest,
  settingsFor,
  takesLayer,
} from "./model/settings.js"
export { send, type SendOptions, type SendResult, type SendTransport } from "./model/send.js"
// Approvals of plugin tools (plugin API v3 14.1): the H7 name, the "always allow" rule and the confirm text.
export {
  alwaysAllowLabel,
  fillConfirm,
  H7_MCP_PREFIX,
  isPluginTool,
  MAX_HOLE,
  type PluginToolAsk,
  pluginToolAsk,
  pluginToolName,
  type RuleScope,
  type ToolConfirm,
  type ToolViewLike,
} from "./model/approvals.js"
// Pairing (contract spec 6.4): the key store and pairing steps; each platform supplies storage.
export {
  CLI_TOOLS,
  DEBUG_TOOLS,
  ensureKey,
  type KeyStore,
  lacksNamed,
  LOCAL_ISOLATION,
  LOCAL_TOOLS,
  MemoryKeyStore,
  NOT_PAIRED,
  type PairFn,
  type Pairing,
  type PairingLookup,
  type PairingOptions,
  type PairingResult,
  type PairingStep,
  type PairReason,
  pairReason,
  preparePairing,
  refusedUnpaired,
} from "./model/pairing.js"
