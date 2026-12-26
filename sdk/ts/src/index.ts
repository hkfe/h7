// @h7/client: the TypeScript client of H7 0.6.0.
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
// Client parity: warnings and tolerant readers (the client decides how to show a warning).
export { bool, type Dict, dict, field, list, num, str } from "./client/tolerant.js"
export { type ClientWarning, type ClientWarningKind, Warnings } from "./client/warnings.js"
