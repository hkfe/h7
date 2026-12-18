// JSON lines: one object per line, UTF-8, `\n`.

/** Lines longer than this are an error and close the connection. */
export const MAX_LINE = 16 * 1024 * 1024

/** Splits incoming bytes into lines. */
export class LineReader {
  private parts: Buffer[] = []
  private size = 0

  /** The complete lines in `chunk`; throws when a line is too long. */
  push(chunk: Buffer): string[] {
    const lines: string[] = []
    let start = 0
    for (let at = chunk.indexOf(10); at !== -1; at = chunk.indexOf(10, start)) {
      this.add(chunk.subarray(start, at))
      lines.push(Buffer.concat(this.parts).toString("utf8").replace(/\r$/, ""))
      this.parts = []
      this.size = 0
      start = at + 1
    }
    if (start < chunk.length) this.add(chunk.subarray(start))
    return lines.filter((line) => line.length > 0)
  }

  private add(part: Buffer) {
    this.size += part.length
    if (this.size > MAX_LINE) throw new Error("a line is longer than 16 MiB")
    this.parts.push(part)
  }
}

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
