import { expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"

import { type BugDeps, runBug } from "../src/bug"
import { issueBody, issueTitle, newIssueUrl, PUBLIC_ASK, publicArgs, type Ran, URL_BODY_MAX } from "../src/bug_public"

const section = (title: string, body: string) => `\n## ${title}\n\n\`\`\`text\n${body}\n\`\`\`\n`

const REPORT =
  "<!-- h7 bug report: written on this machine, scrubbed; read it before you share it -->\n" +
  section("Versions", "h7-server 0.6.0\nos macos aarch64") +
  section("Crash", "none on file") +
  section("Plugins", "approvals 1.2.0 (registry)") +
  section("Config keys", "backends.claude.enabled") +
  section("Live server", "h7-server 0.6.0, up since 2027-01-02T09:00:00.000Z") +
  section("Debug records", `{"kind":"in"}\n`.repeat(20_000))

interface World {
  deps: BugDeps
  gh: string[][]
  opened: string[]
  printed: string[]
  asked: string[]
  home: string
  ran: string[][]
}

function world(over: { authed?: boolean; created?: Ran; terminal?: boolean; answer?: string; opens?: boolean; report?: string } = {}): World {
  const home = mkdtempSync(join(tmpdir(), "h7-bug-public-"))
  const w: World = { gh: [], opened: [], printed: [], asked: [], home, ran: [], deps: {} }
  w.deps = {
    env: { H7_HOME: home },
    link: async () => "h7-server is not running",
    terminal: over.terminal ?? false,
    ask: async (q) => (w.asked.push(q), over.answer ?? ""),
    note: () => {},
    now: () => new Date("2027-01-02T09:11:17.123Z"),
    run: (argv) => {
      w.ran.push(argv)
      const out = argv[argv.indexOf("--out") + 1]!
      mkdirSync(dirname(out), { recursive: true })
      writeFileSync(out, over.report ?? REPORT)
      return 0
    },
    public: {
      version: "0.6.0",
      platform: "darwin",
      print: (t) => void w.printed.push(t),
      gh: (args) => {
        w.gh.push(args)
        if (args[0] === "auth") return { status: over.authed === false ? 1 : 0, stdout: "", stderr: "" }
        return over.created ?? { status: 0, stdout: "https://github.com/hkfe/h7/issues/2100\n", stderr: "" }
      },
      openUrl: (url) => (w.opened.push(url), over.opens ?? true),
    },
  }
  return w
}

test("the title is the one given, or the version and OS", () => {
  expect(issueTitle(undefined, "0.6.0", "darwin")).toBe("Bug: h7 0.6.0 on macOS")
  expect(issueTitle("New threads fail\nmore", "0.6.0", "linux")).toBe("Bug: New threads fail")
})

test("--public, --title and --yes are h7's; without --public they go to h7-server", () => {
  expect(publicArgs(["--public", "--title", "x", "--yes", "--with-log"])).toEqual({ public: true, title: "x", yes: true, rest: ["--with-log"] })
  expect(publicArgs(["--yes"])).toEqual({ public: false, yes: false, rest: ["--yes"] })
  expect(publicArgs(["--public", "--issue"]).problem).toContain("--issue")
  expect(publicArgs(["--public", "--title"]).problem).toBe("--title needs a title")
})

test("the body has the short sections and names the local file, never the records or its folder", () => {
  const body = issueBody(REPORT, "/Users/me/.h7/bug-reports/bug-1.md")
  for (const t of ["Versions", "Crash", "Plugins", "Config keys", "Live server"]) expect(body).toContain(`### ${t}`)
  expect(body).not.toContain("Debug records\n")
  expect(body).not.toContain('{"kind":"in"}')
  expect(body).toContain("`bug-1.md`")
  expect(body).toContain("It also has: Debug records.")
  expect(body).not.toContain("/Users/me")
  expect(body.length).toBeLessThan(65_536)
})

test("the new-issue address cuts the body to fit", () => {
  const { url, cut } = newIssueUrl("Bug: x", "a".repeat(URL_BODY_MAX + 10))
  expect(cut).toBe(true)
  expect(url).toStartWith("https://github.com/hkfe/h7/issues/new?title=Bug%3A%20x&body=")
  expect(newIssueUrl("t", "short").cut).toBe(false)
})

test("--yes files it with gh and says the issue's address", async () => {
  const w = world()
  expect(await runBug(["--public", "--yes", "--title", "New threads fail"], w.deps)).toBe(0)
  // The report goes where h7-server names it by default, and h7 reads it back.
  expect(w.ran[0]).toEqual(["--out", join(w.home, "bug-reports", `bug-20270102T091117Z-${process.pid}.md`)])
  expect(w.gh[0]).toEqual(["auth", "status"])
  const create = w.gh[1]!
  expect(create.slice(0, 6)).toEqual(["issue", "create", "-R", "hkfe/h7", "--title", "Bug: New threads fail"])
  expect(create[6]).toBe("--body-file")
  expect(w.printed.join("\n")).toContain("This is public")
  expect(w.printed.at(-1)).toBe("Filed https://github.com/hkfe/h7/issues/2100")
  expect(w.opened).toEqual([])
})

test("without --yes and without a terminal nothing is sent", async () => {
  const w = world()
  expect(await runBug(["--public"], w.deps)).not.toBe(0)
  expect(w.gh).toEqual([])
  expect(w.opened).toEqual([])
})

test("in a terminal it asks, and no is the default", async () => {
  const w = world({ terminal: true })
  expect(await runBug(["--public"], w.deps)).toBe(0)
  expect(w.asked.at(-1)).toBe(PUBLIC_ASK)
  expect(w.gh).toEqual([])
  expect(w.printed.at(-1)).toStartWith("Nothing was sent.")
})

test("a yes typed in a terminal files it", async () => {
  const w = world({ terminal: true, answer: "y" })
  expect(await runBug(["--public"], w.deps)).toBe(0)
  expect(w.gh[1]?.[5]).toBe("Bug: h7 0.6.0 on macOS")
})

test("without gh signed in it opens the new-issue page", async () => {
  const w = world({ authed: false })
  expect(await runBug(["--public", "--yes"], w.deps)).toBe(0)
  expect(w.gh).toEqual([["auth", "status"]])
  expect(w.opened).toHaveLength(1)
  expect(w.opened[0]).toStartWith("https://github.com/hkfe/h7/issues/new?title=Bug%3A%20h7%200.6.0%20on%20macOS&body=")
  expect(w.printed.at(-1)).toContain("Opened the new-issue page")
})

test("when gh fails, or no browser opens, the address is still given", async () => {
  const w = world({ created: { status: 1, stdout: "", stderr: "HTTP 403" }, opens: false })
  expect(await runBug(["--public", "--yes"], w.deps)).toBe(0)
  expect(w.printed.join("\n")).toContain("gh could not file it (HTTP 403)")
  expect(w.printed.at(-1)).toContain("https://github.com/hkfe/h7/issues/new?")
})

test("--public with --issue is refused before anything is written", async () => {
  const w = world()
  expect(await runBug(["--public", "--issue"], w.deps)).not.toBe(0)
  expect(w.ran).toEqual([])
})
