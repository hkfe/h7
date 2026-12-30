// Coded errors (spec 10.2). Server errors keep the server's code, message,
// next step and cause; the SDK's own codes are the h7/sdk_* table below.

export const SDK_ERRORS = {
  "h7/sdk_bad_address": { message: "not an h7:// address", next: "addresses look like h7://owner/node/kind/id" },
  "h7/sdk_decode": { message: "a message from the server could not be read", next: "run a client and server of the same H7 version" },
  "h7/sdk_bad_frame": { message: "a broken frame on the pipe", next: "reconnect; if it repeats, report it with server.log" },
  "h7/sdk_frame_too_large": { message: "a frame over the size limit", next: "send smaller messages (16 MiB at most)" },
  "h7/sdk_handshake": { message: "the handshake failed", next: "check that the server runs and that this client is paired" },
  "h7/sdk_refused": { message: "the server refused this client", next: "pair this client with the server (h7 pair) and try again" },
  "h7/sdk_protocol": { message: "the server broke the link protocol", next: "run a client and server of the same H7 version" },
  "h7/sdk_spoofed": { message: "an envelope from an address the server does not speak for", next: "reconnect; if it repeats, report it" },
  "h7/sdk_timeout": { message: "no answer in time", next: "the server may be busy; try again" },
  "h7/sdk_closed": { message: "the connection is closed", next: "connect again" },
  "h7/sdk_reconnected": { message: "the stream ended with its connection", next: "nothing to do: the client opens it again" },
  "h7/sdk_not_attached": { message: "not attached to the gateway yet", next: "wait for the attach to finish" },
  "h7/sdk_key": { message: "the client key could not be read", next: "pair this client (h7 pair) so its key file exists" },
  "h7/sdk_wrong_server": {
    message: "the server is not the H7 node this client expects",
    next: "another program may hold the endpoint: stop it (h7 stop), start the H7 server and connect again; if the node's key changed, check identity/known.toml",
  },
  "h7/sdk_not_plugin_action": { message: "not a plugin's action", next: "press only actions whose source is plugin:<name>" },
  "h7/sdk_node_key": { message: "the node's key could not be read", next: "start the H7 server once on this home, so it writes identity/known.toml" },
} as const

export type SdkCode = keyof typeof SDK_ERRORS

export class H7Error extends Error {
  readonly code: string
  readonly next: string
  readonly causeText: string
  readonly details: Uint8Array
  readonly retryAfterMs?: number

  constructor(code: string, message: string, opts: { next?: string; cause?: string; details?: Uint8Array; retryAfterMs?: number } = {}) {
    super(message)
    this.name = "H7Error"
    this.code = code
    this.next = opts.next ?? ""
    this.causeText = opts.cause ?? ""
    this.details = opts.details ?? new Uint8Array()
    if (opts.retryAfterMs !== undefined) this.retryAfterMs = opts.retryAfterMs
  }

  /** One of the SDK's own errors, with an optional detail after its message. */
  static sdk(code: SdkCode, detail?: string): H7Error {
    const known = SDK_ERRORS[code]
    return new H7Error(code, detail ? `${known.message}: ${detail}` : known.message, { next: known.next })
  }
}

/**
 * The text a client shows for the server's words: the message and, when not
 * empty, its `next` on its own line. A next step the message already ends
 * with is shown once. Empty when the server sent no words, so the client
 * shows nothing. Clients add no words of their own (design section 3).
 */
export function serverText(words: { readonly message: string; readonly next: string }): string {
  const message = words.message.trimEnd()
  const next = words.next.trim()
  if (!next || message.endsWith(next)) return message
  if (!message) return next
  return `${message}\n${next}`
}

/** Any thrown value as a coded error; a non-H7 value gets `fallback` and keeps its text as the cause. Internal, not exported from the package. */
export function asH7(e: unknown, fallback: SdkCode = "h7/sdk_closed"): H7Error {
  if (e instanceof H7Error) return e
  const text = e instanceof Error ? `${e.name}: ${e.message}` : e === undefined ? "" : String(e)
  const known = SDK_ERRORS[fallback]
  const message = e instanceof Error ? `${known.message}: ${e.message}` : known.message
  return new H7Error(fallback, message, { next: known.next, cause: text })
}
