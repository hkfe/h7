// What the TUI shows when the server refuses this client at connect
// (client parity, design section 4: a version mismatch is refused, never
// warned). The server's text is the message; the TUI adds no words of its own.

/**
 * Codes the SDK treats as a server refusal that redialing cannot fix.
 * Mirrors the refusal names in the SDK Dialer's `FATAL_CODES`
 * (sdk/ts/src/wire/dialer.ts) and the codes sdk/ts/src/wire/handshake.ts
 * raises. Replace this with an import once the SDK exports it.
 */
const REFUSAL_CODES: ReadonlySet<string> = new Set(["h7/wire_version", "h7/wire_feature_missing", "h7/sdk_refused"])

/** The server's message and, when given, its `next` on its own line, both
 * exactly as sent. Undefined for any code that is not a refusal. */
export function refusalText(error: { code: string; message: string; next?: string }): string | undefined {
  if (!REFUSAL_CODES.has(error.code)) return undefined
  return error.next ? `${error.message}\n${error.next}` : error.message
}
