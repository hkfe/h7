// How the command line's own results look (`h7 stop`, errors), the way
// h7up's `ui.Output` shows `h7 update`: a green check, a red cross, grey
// details, H7's orange. Plain text, unchanged, where nothing should be
// drawn: not a terminal (h7up reads `h7 stop`'s output), NO_COLOR,
// TERM=dumb, CI or H7_PLAIN.

export interface CliStyle {
  rich: boolean
  unicode: boolean
}

interface Stream {
  isTTY?: boolean
}

/** Whether `stream` gets colour and symbols. */
export function cliStyle(stream: Stream, env: NodeJS.ProcessEnv = process.env, platform: string = process.platform): CliStyle {
  const plain =
    !stream.isTTY || !!env.H7_PLAIN || !!env.NO_COLOR || (env.TERM ?? "").toLowerCase() === "dumb" || !!env.CI || !!env.GITHUB_ACTIONS
  // The classic Windows console's fonts lack ✓ and ✗; Windows Terminal and the rest have them.
  const unicode = platform !== "win32" || !!env.WT_SESSION || !!env.TERM_PROGRAM || !!env.TERM
  return { rich: !plain, unicode }
}

const sgr = (code: string, text: string) => `\x1b[${code}m${text}\x1b[0m`

/** A command that ended well: "✓ Stopped h7-server". */
export function okLine(style: CliStyle, text: string): string {
  if (!style.rich) return text
  return `  ${sgr("32", style.unicode ? "\u2713" : "\u221a")} ${text}`
}

/** A fact, not a result: "h7-server is not running", in grey. */
export function infoLine(style: CliStyle, text: string): string {
  if (!style.rich) return text
  return `  ${sgr("38;5;245", `\u00b7 ${text}`)}`
}

/** A failure: "h7: <why>" becomes a red cross and the reason. */
export function errorLine(style: CliStyle, text: string): string {
  if (!style.rich) return text
  const why = text.startsWith("h7: ") ? text.slice("h7: ".length) : text
  return `  ${sgr("31", style.unicode ? "\u2717" : "\u00d7")} ${sgr("1", "Error")}  ${why}`
}
