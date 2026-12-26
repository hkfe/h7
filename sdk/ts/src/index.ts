// @h7/sdk: the TypeScript client of H7 0.6.0.
export { Address, SCHEME } from "./address.js"
export { H7Error, SDK_ERRORS, type SdkCode } from "./errors.js"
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
export { Dialer, type DialerOptions, type DialFn, FATAL_CODES, type LinkStatus } from "./wire/dialer.js"
export { CLIENT_FEATURES, clientHello, type Peer } from "./wire/handshake.js"
export { newSeed, type Signer, signerFromSeed } from "./wire/keys.js"
export { BUSY_WAIT_MS, CLIENT_MAILBOX, fromServiceError, Rpc, type RpcOptions, serviceAddress, type StreamHandle } from "./client/rpc.js"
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
