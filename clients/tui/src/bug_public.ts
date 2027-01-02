// `h7 bug --public`: the report `h7 bug` writes, then its short sections
// filed as a new issue on hkfe/h7. It shows what it sends and files only
// after --yes, or a yes typed in a terminal. With `gh` signed in it files
// the issue; otherwise it opens the new-issue page with the body filled in.
//
// Only sections h7-server already scrubbed are sent, and only the short
// ones: the debug records and the server log stay in the local file (a
// GitHub issue body holds 65536 characters; a report with records is far
// bigger). The local file's name is said, never its folder.

import { spawn, spawnSync } from "node:child_process"
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { basename, join } from "node:path"

import { Codes } from "@h7/client"

import { fail } from "./exit"
import { CLIENT_VERSION } from "./version"

export const REPO = "hkfe/h7"

/** The sections an issue gets, in this order; the rest stay in the file. */
export const SENT = ["Versions", "Crash", "Plugins", "Config keys", "Live server"]

/** GitHub refuses an issue body over 65536 characters; this leaves room. */
export const BODY_MAX = 60_000
/** The most of the body the new-issue address carries. */
export const URL_BODY_MAX = 6_000

/** What h7 bug asks before it files in public. */
export const PUBLIC_ASK = "File this as a public issue on github.com/hkfe/h7? [y/N] "

/** `--public`, `--title T` and `--yes` taken out of `h7 bug`'s argv. */
export interface PublicArgs {
  public: boolean
  title?: string
  yes: boolean
  /** The rest, for h7-server bug. */
  rest: string[]
  /** Why these flags cannot run; unset when they can. */
  problem?: string
}

export function publicArgs(argv: string[]): PublicArgs {
  const out: PublicArgs = { public: false, yes: false, rest: [] }
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i]!
    if (a === "--public") out.public = true
    else if (a === "--yes" || a === "-y") out.yes = true
    else if (a === "--title") {
      const t = argv[++i]
      if (t === undefined || t.trim() === "") out.problem = "--title needs a title"
      else out.title = t.trim()
    } else out.rest.push(a)
  }
  if (!out.public) {
    // Without --public these are not h7 bug's: h7-server says so.
    return { public: false, yes: false, rest: argv }
  }
  if (out.rest.includes("--issue")) out.problem ??= "--public and --issue both file the report; use one"
  if (out.rest.includes("--list")) out.problem ??= "--public files a report; --list only lists crashes"
  return out
}

/** The OS as people name it. */
export function osName(platform: string = process.platform): string {
  return platform === "darwin" ? "macOS" : platform === "win32" ? "Windows" : platform === "linux" ? "Linux" : platform
}

/** `Bug: <title>`, or `Bug: h7 <version> on <os>` without one. */
export function issueTitle(title: string | undefined, version: string = CLIENT_VERSION, platform: string = process.platform): string {
  const first = title?.split(/\r?\n/)[0]?.trim()
  return `Bug: ${first ? first : `h7 ${version} on ${osName(platform)}`}`
}

/** The report's sections by title, as h7-server renders them. */
export function sections(markdown: string): Map<string, string> {
  const found = new Map<string, string>()
  for (const m of markdown.matchAll(/^## (.+)\n\n```text\n([\s\S]*?)\n```$/gm)) found.set(m[1]!, m[2]!)
  return found
}

/** The issue body: the short sections and where the rest is. */
export function issueBody(markdown: string, file: string): string {
  const all = sections(markdown)
  const parts = ["<!-- filed with h7 bug --public; scrubbed on the reporter's machine -->"]
  for (const title of SENT) {
    const body = all.get(title)
    if (body !== undefined) parts.push(`### ${title}\n\n\`\`\`text\n${body}\n\`\`\``)
  }
  const kept = [...all.keys()].filter((t) => !SENT.includes(t))
  const rest = kept.length > 0 ? ` It also has: ${kept.join(", ")}.` : ""
  const note = `The full report is \`${basename(file)}\` in the reporter's H7 home (\`bug-reports\`), not sent here: an issue holds 65536 characters and the debug records are large.${rest} Ask the reporter for it if you need it.`
  const head = parts.join("\n\n")
  const room = BODY_MAX - note.length - 64
  const cut = head.length > room ? `${head.slice(0, room)}\n\`\`\`\n\n(cut to fit an issue)` : head
  return `${cut}\n\n${note}\n`
}

/** The new-issue page with `title` and `body` filled in, the body cut to fit an address. */
export function newIssueUrl(title: string, body: string): { url: string; cut: boolean } {
  const cut = body.length > URL_BODY_MAX
  const sent = cut ? `${body.slice(0, URL_BODY_MAX)}\n\n(cut to fit the address: the rest is in the local report)` : body
  return { url: `https://github.com/${REPO}/issues/new?title=${encodeURIComponent(title)}&body=${encodeURIComponent(sent)}`, cut }
}

/** `text` safe to show in a terminal: control characters but newlines and tabs become `?`. */
function shown(text: string): string {
  return text.replace(/[\u0000-\u0008\u000b-\u001f\u007f-\u009f]/g, "?")
}

export interface Ran {
  status: number | null
  stdout: string
  stderr: string
}

export interface PublicDeps {
  /** Runs `gh ...args`; its status and output, status null when gh is not there. */
  gh?: (args: string[]) => Ran
  /** Opens `url` in the browser; whether it could. */
  openUrl?: (url: string) => boolean
  /** Whether both stdin and stdout are a terminal, so it may ask. */
  terminal?: boolean
  /** Asks one question and reads the answer. */
  ask?: (question: string) => Promise<string>
  /** What is shown: the preview and the outcome; default stdout. */
  print?: (text: string) => void
  /** Reads the written report. */
  read?: (path: string) => string
  version?: string
  platform?: string
}

/** Files the report at `file` as a public issue; the exit code. */
export async function filePublic(file: string, args: PublicArgs, deps: PublicDeps, ask: (q: string) => Promise<string>, terminal: boolean): Promise<number> {
  const print = deps.print ?? ((t: string) => void process.stdout.write(`${t}\n`))
  let markdown: string
  try {
    markdown = (deps.read ?? ((p: string) => readFileSync(p, "utf8")))(file)
  } catch (error) {
    return fail(Codes.BUG_REPORT, `h7 bug: cannot read ${file} (${(error as Error).message}); nothing was sent`)
  }
  const title = issueTitle(args.title, deps.version, deps.platform)
  const body = issueBody(markdown, file)
  print(`\nThis is public: anyone can read an issue on github.com/${REPO}. It will send:\n`)
  print(`Title: ${shown(title)}\n`)
  print(shown(body))
  if (!args.yes) {
    if (!terminal) return fail(Codes.BUG_REPORT, `h7 bug: --public publishes the report, so without a terminal it needs --yes; nothing was sent. The report is ${file}`)
    const answer = await ask(PUBLIC_ASK)
    if (!/^y(es)?$/i.test(answer.trim())) {
      print(`Nothing was sent. The report is ${file}`)
      return 0
    }
  }
  const gh = deps.gh ?? runGh
  if (gh(["auth", "status"]).status === 0) {
    const dir = mkdtempSync(join(tmpdir(), "h7-issue-"))
    try {
      const bodyFile = join(dir, "body.md")
      writeFileSync(bodyFile, body, { mode: 0o600 })
      const made = gh(["issue", "create", "-R", REPO, "--title", title, "--body-file", bodyFile])
      if (made.status === 0) {
        const url = made.stdout.trim().split(/\r?\n/).pop() ?? ""
        print(`Filed ${url}`)
        return 0
      }
      print(`gh could not file it (${shown(made.stderr.trim()) || `exit ${made.status}`}); opening the new-issue page instead.`)
    } finally {
      rmSync(dir, { recursive: true, force: true })
    }
  }
  const { url, cut } = newIssueUrl(title, body)
  const opened = (deps.openUrl ?? openUrl)(url)
  const cutNote = cut ? ` The body was cut to ${URL_BODY_MAX} characters to fit the address; paste the rest from ${file}.` : ""
  if (opened) print(`Opened the new-issue page in your browser: check it and press Submit.${cutNote}`)
  else print(`Could not open a browser. Open this address to file it:\n${url}${cutNote}`)
  return 0
}

/** Runs gh with no window; status null when it cannot be run. */
function runGh(args: string[]): Ran {
  const done = spawnSync("gh", args, { encoding: "utf8", windowsHide: true, timeout: 60_000 })
  if (done.error) return { status: null, stdout: "", stderr: done.error.message }
  return { status: done.status, stdout: done.stdout ?? "", stderr: done.stderr ?? "" }
}

/** Opens `url` with the system's opener; whether it started. */
function openUrl(url: string): boolean {
  const [cmd, ...pre] =
    process.platform === "darwin" ? ["open"] : process.platform === "win32" ? ["rundll32", "url.dll,FileProtocolHandler"] : ["xdg-open"]
  try {
    const child = spawn(cmd!, [...pre, url], { stdio: "ignore", detached: true, windowsHide: true })
    child.on("error", () => {})
    child.unref()
    return child.pid !== undefined
  } catch {
    return false
  }
}
