// The words after a finished thought's line, "▸ thought for 7s · parsing
// argv": the first words of what the model thought. 0.5's `thinking`
// plugin, as its last change (#1463) made them read; on 0.6 transcript
// decoration is the client's own (spec 9.3). The `thinking.summary`
// setting turns them off.

/** The setting that says what follows a thought's line: `visible` or `off`. */
export const THINKING_SUMMARY = "thinking.summary"

/** The most words of a thought that are shown. */
const MOST = 8

/** Lead-ins left out, in this order (each one only at the start). */
const LEADS = [
  "the user wants me to ",
  "the user wants ",
  "the user is asking me to ",
  "the user is asking ",
  "the user asks ",
  "i need to ",
  "i should ",
  "i'll ",
  "i will ",
  "let me ",
  "now i ",
  "now ",
  "okay, ",
  "ok, ",
  "ok so ",
  "so ",
  "first, ",
  "first ",
]

/** Words a cut sentence does not end with. */
const LOOSE = new Set("a an and as at but by for from in is it its of on or so that the to was with".split(" "))

/** The first line's first sentence, its spaces made single. A dot in a word ends none: "parse.rs". */
function sentence(text: string): string {
  const line = (/^\s*([^\n]*)/.exec(text)?.[1] ?? "").replace(/\s+/g, " ")
  return /^([\s\S]*?)[.!?]+ /.exec(line)?.[1] ?? line
}

/**
 * The first sentence's first words, without "I need to" and the like,
 * lowercased at the start: "parsing argv first". One that goes on ends in
 * "…", never on a loose word such as "in". "" for no text.
 */
export function thoughtWords(text: string): string {
  let first = sentence(text)
  for (const lead of LEADS) if (first.toLowerCase().startsWith(lead)) first = first.slice(lead.length)
  first = first.replace(/ +$/, "")
  const words = first.split(/\s+/).filter((w) => w !== "")
  let summary = words.slice(0, MOST).join(" ")
  const cut = summary.length < first.length
  if (cut) {
    const kept = summary.split(" ")
    while (kept.length > 1 && LOOSE.has(kept.at(-1)!.toLowerCase())) kept.pop()
    summary = kept.join(" ")
  }
  summary = summary.replace(cut ? /[.!?:;,]+$/ : /[!-/:-@[-`{-~]+$/, "")
  if (summary === "") return ""
  return summary.charAt(0).toLowerCase() + summary.slice(1) + (cut ? "…" : "")
}
