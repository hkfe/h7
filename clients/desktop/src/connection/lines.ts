// JSON lines: one object per line, UTF-8, `\n`. The page only writes them:
// what comes in is read by the transport (LineReader in test/socket.ts, for
// the tests; the Rust core in the app).

/** Half a surrogate pair with no other half. */
const LONE_SURROGATE = /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/g

/**
 * A message as one line. Half a surrogate pair (cut text, a bad paste)
 * becomes U+FFFD: JSON.stringify would write it as a `\udXXX` escape, which
 * the server's JSON reader refuses, and the request would get no answer.
 */
export function encode(message: unknown): string {
  const whole = (_key: string, value: unknown) => (typeof value === "string" ? value.replace(LONE_SURROGATE, "\uFFFD") : value)
  return `${JSON.stringify(message, whole)}\n`
}
