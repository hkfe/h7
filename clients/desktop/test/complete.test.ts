// The `/` and `@` menus: what they list, what is chosen, and what a choice
// puts in the text. After the TUI's menu, attach and app tests.

import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"

import type { Link } from "../src/connection/link"
import type { Command } from "../src/protocol"
import { Commands, Complete, countOf, exactAt, exactOnly, filter, fuzzy, grouped, hereOf, listHeight, mentionAt, menuAria, parseCommand, type Place, query, routeOf, tag } from "../src/state/complete"
import { ownView } from "../src/state/plugins"
import { noNative } from "./sdk_fakes"

const command = (name: string, source: Command["source"], extra: Partial<Command> = {}): Command => ({ name, description: "does things", source, runs: true, ...extra })

const LIST = [
  command("help", "h7"),
  command("plugin", "h7"),
  command("clear", "script", { detail: "chats" }),
  command("model", "script", { detail: "models" }),
  command("mode", "script", { detail: "models" }),
  command("rename", "script", { detail: "chats" }),
  command("resume", "script", { detail: "chats" }),
  command("fork", "script", { detail: "fork" }),
  command("tidy", "skill", { detail: "user" }),
  command("acme:lint", "plugin"),
  command("compact", "claude"),
]

const THREAD: Place = { session_id: "s", cwd: "/w" }
const HOME: Place = { cwd: "/w" }

const tick = () => Bun.sleep(1)

/** The menus on a server that has `list`, in a folder of `files`; what each answers can be changed. */
function world(list: Command[] = LIST, files: string[] = []) {
  const w = {
    list,
    files,
    more: false,
    /** Thrown in place of an answer, once each. */
    errors: [] as object[],
    refused: undefined as object | undefined,
    asked: [] as object[],
    walked: [] as string[],
    /** While set, no answer comes until it is resolved. */
    gate: undefined as Promise<void> | undefined,
    time: 0,
    text: "",
  }
  const request = async (message: object) => {
    w.asked.push(message)
    const error = w.errors.shift()
    await w.gate
    if (error) throw error
    return { commands: w.list }
  }
  const listFiles = async (folder: string) => {
    w.walked.push(folder)
    await w.gate
    if (w.refused) throw w.refused
    return { files: w.files, more: w.more }
  }
  const commands = new Commands({ request } as unknown as Link)
  commands.retryMs = 1
  const complete = new Complete(commands, { ...noNative, listFiles }, () => w.time)
  const type = async (text: string, place = THREAD, caret = text.length) => {
    w.text = text
    complete.typed(text, caret, place)
    await tick()
  }
  /** A key that chooses, and the text after it. */
  const choose = (key: "tab" | "enter") => {
    const put = complete.choose(key === "tab")
    if (put) w.text = w.text.slice(0, put.start) + put.text + w.text.slice(put.end)
    return put
  }
  const names = () => complete.menu?.entries.map((entry) => entry.name)
  const chosen = () => complete.menu?.entries[complete.menu.at]
  return Object.assign(w, { commands, complete, type, choose, names, chosen })
}

// The list.

test("every row says where it comes from, and of a shared name which one runs", () => {
  const all = [
    command("quit", "h7"),
    command("hello", "script", { detail: "hello.luau" }),
    command("fork", "script", { detail: "fork/src/init.luau" }),
    command("clear", "h7"),
    command("clear", "claude", { runs: false }),
    command("review", "skill", { detail: "user" }),
    command("review", "project", { runs: false }),
    command("claude:usage", "claude", { sends: "usage" }),
    command("claude:lint", "skill", { detail: "user" }),
  ]
  expect(all.map((c) => tag(c, all))).toEqual(["h7", "script · hello.luau", "fork", "h7 · runs", "claude · shadowed", "skill · user · runs", "project · shadowed", "claude · sends /usage", "skill · user"])
})

test("the menu shows only while the first word is typed", () => {
  expect(query("/mo")).toBe("mo")
  expect(query("/")).toBe("")
  expect(query("/model haiku")).toBeUndefined()
  expect(query("/model\n")).toBeUndefined()
  expect(query("hello")).toBeUndefined()
})

test("names that start with what is typed come first", () => {
  expect(filter([...LIST, command("commit-model", "user")], "MOD").map((c) => c.name)).toEqual(["model", "mode", "commit-model"])
  expect(grouped(filter([command("to-fork", "script"), command("fork", "claude")], "fork"), "fork").map((c) => c.name)).toEqual(["fork", "to-fork"])
})

test("a command line splits into name and arguments", () => {
  expect(parseCommand("/model  haiku ")).toEqual({ name: "model", args: "haiku" })
  expect(parseCommand("/help")).toEqual({ name: "help", args: "" })
  expect(parseCommand("/rename a\nb")).toEqual({ name: "rename", args: "a\nb" })
  expect(parseCommand("hello")).toBeUndefined()
  expect(parseCommand("/")).toBeUndefined()
})

test("a name typed in full is chosen, even after a longer one or in a later group", () => {
  const all = [command("model", "plugin"), command("mode", "plugin"), command("foo-bar", "skill"), command("foo", "claude")]
  const mode = grouped(filter(all, "mode"), "mode")
  expect(mode.map((c) => c.name)).toEqual(["mode", "model"])
  expect(exactAt(mode, "mode")).toBe(0)
  const foo = grouped(filter(all, "foo"), "foo")
  expect(foo.map((c) => c.name)).toEqual(["foo-bar", "foo"])
  expect(exactAt(foo, "FOO")).toBe(1)
  expect(exactAt(foo, "fo")).toBe(0)
  // The server tells these apart.
  const both = [command("claude:Review", "plugin"), command("claude:review", "skill")]
  expect(exactAt(both, "claude:review")).toBe(1)
  expect(exactOnly(both, "claude:REVIEW")).toBe(-1)
})

// What is sent.

test("every command the core lets through is offered here, or left out on purpose", () => {
  const rust = readFileSync(join(import.meta.dir, "../src-tauri/src/gate/settings.rs"), "utf8")
  const rule = /fn command\([\s\S]*?\n}/.exec(rust)![0]
  const passes = new Set([...rule.matchAll(/^ {8}((?:"\w+"(?: \| )?)+)/gm)].flatMap((m) => [...m[1]!.matchAll(/"(\w+)"/g)].map((n) => n[1]!)))
  expect([...passes].sort()).toEqual(["backend", "clear", "dispatch", "fork", "group", "model", "pin", "plugin", "plugins", "rename", "resume", "tag", "unpin", "usage", "wt"])
  const all = [...passes].map((name) => command(name, "script"))
  const routes = [...passes].map((name) => [name, routeOf(`/${name} x`, all).kind])
  // Five take no words, and /plugin only some, as the core has it.
  expect(routes.filter(([, kind]) => kind === "refused").map(([name]) => name).sort()).toEqual(["backend", "clear", "pin", "plugin", "resume", "unpin"])
  const none = /"clear"[^\n]*if args\.is_empty\(\)/.exec(rule)![0]
  for (const name of ["clear", "resume", "pin", "unpin"]) {
    expect(none).toContain(`"${name}"`)
  }
  expect(rule).toContain('"backend" if args.is_empty() && thread.is_some() => Ok(None)')
  // Alone each runs: `/rename`, `/usage`, `/wt` and `/backend` open their plugin's view.
  for (const name of passes) expect(routeOf(`/${name}`, all)).toEqual({ kind: "run", name, args: "" })
})

test("on the H7 0.6 link its built-ins /help, /version and /log run here; /quit stays in the terminal", () => {
  const here = hereOf({ catalog: {} })
  expect(hereOf({})).not.toBe(here)
  const all = ["help", "version", "log", "quit"].map((name) => command(name, "h7"))
  expect(routeOf("/help", all, false, here)).toEqual({ kind: "run", name: "help", args: "" })
  expect(routeOf("/version", all, false, here)).toEqual({ kind: "run", name: "version", args: "" })
  expect(routeOf("/log 20 warn", all, false, here)).toEqual({ kind: "run", name: "log", args: "20 warn" })
  expect(routeOf("/help me", all, false, here)).toEqual({ kind: "refused", why: "/help takes nothing after it" })
  expect(routeOf("/quit", all, false, here)).toEqual({ kind: "refused", why: "/quit runs in the terminal window only" })
  expect(routeOf("/help", all, true, here)).toEqual({ kind: "refused", why: "/help needs a thread: write a message first" })
})

test("on the H7 0.6 link a command only the terminal has yet is refused, never sent to the agent as words", () => {
  const here = hereOf({ catalog: {} })
  for (const name of ["effort"]) {
    expect(routeOf(`/${name} x`, [], false, here)).toEqual({ kind: "refused", why: `/${name} is not in the app yet: it runs in the terminal window` })
    // The user's own command of that name is Claude's to run.
    expect(routeOf(`/${name} x`, [command(name, "project")], false, here)).toEqual({ kind: "send" })
    // The 0.5 server lists what it has: a name it lacks is text.
    expect(routeOf(`/${name} x`, [])).toEqual({ kind: "send" })
  }
  expect(routeOf("/usr/bin is full", [], false, here)).toEqual({ kind: "send" })
})

test("on the H7 0.6 link a plugin's command runs on the server, in a thread and on the home screen", () => {
  const here = hereOf({ catalog: {} })
  const all = [command("usage", "plugin"), command("review", "skill"), command("wt", "plugin", { runs: false }), command("wt", "skill")]
  for (const home of [false, true]) expect(routeOf("/usage 7d", all, home, here)).toEqual({ kind: "run", name: "usage", args: "7d", own: "its plugin" })
  for (const text of ["/review", "/wt new"]) expect(routeOf(text, all, false, here)).toEqual({ kind: "send" })
})

test("H7's other commands stay here with why, and never go to Claude as words", () => {
  for (const name of ["info", "help", "quit", "constructor", "toString"]) {
    expect(routeOf(`/${name} x`, [command(name, "script")])).toEqual({ kind: "refused", why: `/${name} runs in the terminal window only` })
  }
  // The core asks about what lasts, so the words go on as they are.
  const more = [command("wt", "script"), command("backend", "script")]
  expect(routeOf("/wt new fix Mend the build", more)).toEqual({ kind: "run", name: "wt", args: "new fix Mend the build" })
  expect(routeOf("/backend codex", more)).toEqual({ kind: "refused", why: "/backend takes nothing after it" })
  // Alone it opens the list (sends.ts).
  expect(routeOf("/model", LIST)).toEqual({ kind: "run", name: "model", args: "" })
  expect(routeOf("/model opus high", LIST)).toEqual({ kind: "run", name: "model", args: "opus high" })
})

test("Claude's commands and what is no command are sent", () => {
  for (const text of ["/compact", "/tidy up", "/acme:lint", "/usr/bin is full", "hello", "/", "/claude:clear"]) expect(routeOf(text, LIST)).toEqual({ kind: "send" })
  // One of Claude's that has the name of ours, and runs.
  expect(routeOf("/plugin", [command("plugin", "script", { runs: false }), command("plugin", "user")])).toEqual({ kind: "send" })
})

test("on the home screen only /resume runs", () => {
  expect(routeOf("/resume", LIST, true)).toEqual({ kind: "run", name: "resume", args: "" })
  expect(routeOf("/fork", LIST, true)).toEqual({ kind: "refused", why: "/fork needs a thread: write a message first" })
  expect(routeOf("/help", LIST, true)).toEqual({ kind: "refused", why: "/help runs in the terminal window only" })
  // A plugin of the user's own may have taken it over: that one needs a thread.
  expect(routeOf("/resume", [command("resume", "script", { detail: "notes/src/init.luau" })], true)).toEqual({ kind: "refused", why: "/resume needs a thread: write a message first" })
  expect(routeOf("/compact", LIST, true)).toEqual({ kind: "send" })
})

test("/mode sets only what the app's own list has, and /plugin only shows", () => {
  const all = [...LIST, command("dispatch", "script", { detail: "dispatch/src/init.luau" })]
  for (const text of ["/mode", "/mode plan", "/mode ACCEPTEDITS", "/plugin", "/plugin list", "/plugin info git", "/plugin search git status", "/dispatch status", "/dispatch The list is empty"]) expect([text, routeOf(text, all).kind]).toEqual([text, "run"])
  const why = (text: string) => (routeOf(text, all) as { why?: string }).why
  for (const word of ["bypassPermissions", "bypasspermissions"]) expect(why(`/mode ${word}`)).toContain("never turns approvals off")
  expect(why("/mode dontAsk")).toBe("The mode is one of default, plan, acceptEdits, auto")
  for (const verb of ["install", "update", "remove", "reset-defaults", "allow"]) expect(why(`/plugin ${verb} x`)).toContain("terminal window only")
  expect(why("/plugin settings git")).toContain("changed in the terminal window only")
  expect(why("/plugin info")).toContain("the name of one plugin")
})

test("a command of the user's own plugin or script runs, also one that took over a name of H7's", () => {
  const of = (name: string, detail: string) => [command(name, "script", { detail })]
  expect(routeOf("/note a\nb", of("note", "notes/src/init.luau"))).toEqual({ kind: "run", name: "note", args: "a\nb", own: "notes" })
  expect(routeOf("/note", of("note", "note.luau"))).toEqual({ kind: "run", name: "note", args: "", own: "note.luau" })
  expect(routeOf("/pin x", of("pin", "notes\\init.luau"))).toEqual({ kind: "run", name: "pin", args: "x", own: "notes" })
  expect(routeOf("/note", of("note", "notes/src/init.luau"), true)).toEqual({ kind: "refused", why: "/note needs a thread: write a message first" })
  // One more of H7's own is not known here.
  expect(routeOf("/more", of("more", "usage/src/init.luau")).kind).toBe("refused")
})

test("H7's own plugins are the same here, in the core and in the registry", () => {
  const read = (path: string) => readFileSync(join(import.meta.dir, path), "utf8").replaceAll("\r\n", "\n")
  const names = [...read("../../../plugins/registry.toml").matchAll(/^\[plugins\.(.+)\]\ntier = "official"/gm)].map((m) => m[1]!).sort()
  const rust = /const H7S[^=]*= \[([^\]]*)\]/.exec(read("../src-tauri/src/gate/plugins.rs"))![1]!
  expect([...rust.matchAll(/"([^"]+)"/g)].map((m) => m[1]!)).toEqual(names)
  for (const name of names) expect(ownView(`${name}/x#w1#float`)).toBeUndefined()
  expect([...read("../src/state/plugins.ts").matchAll(/^ {2}"([a-z-]+)",$/gm)].map((m) => m[1]!)).toEqual(names)
  expect(ownView("notes/x#w1#float")).toBe("notes")
})

// The `/` menu.

test("/ lists what works here, by group, and nothing the core refuses", async () => {
  const w = world()
  await w.type("/")
  expect(w.names()).toEqual(["/plugin", "/clear", "/model", "/mode", "/rename", "/resume", "/fork", "/tidy", "/acme:lint", "/compact"])
  expect(w.complete.menu!.entries.map((entry) => entry.group)).toEqual(["H7", undefined, undefined, undefined, undefined, undefined, undefined, "Your commands", "Plugins", "Claude Code"])
  expect(w.complete.menu).toMatchObject({ kind: "command", at: 0, total: 10 })
  expect(w.asked).toEqual([{ type: "commands.list", cwd: "/w", session_id: "s" }])
  await w.type("/mod")
  expect(w.names()).toEqual(["/model", "/mode"])
  // The folder's list, without a thread: H7's commands but /resume need one.
  const home = world()
  await home.type("/", HOME)
  expect(home.names()).toEqual(["/resume", "/tidy", "/acme:lint", "/compact"])
  expect(home.asked).toEqual([{ type: "commands.list", cwd: "/w" }])
})

test("one left out says why once its name is typed in full", async () => {
  const w = world()
  await w.type("/hel")
  expect(w.complete.menu).toBeUndefined()
  await w.type("/help")
  expect(w.complete.menu).toMatchObject({ entries: [], at: -1, note: "/help runs in the terminal window only" })
  // Enter is not the menu's: the text goes on to `routeOf`, which refuses it.
  expect(w.choose("enter")).toBeUndefined()
  expect(w.complete.menu).toBeUndefined()
})

test("Up and Down choose, Tab puts the name in to write on, Enter sends it", async () => {
  const w = world()
  await w.type("/c")
  expect(w.names()).toEqual(["/clear", "/compact", "/acme:lint"])
  w.complete.move(-1)
  expect(w.chosen()!.name).toBe("/clear")
  w.complete.move(1)
  expect(w.chosen()!.name).toBe("/compact")
  w.complete.move(10)
  expect(w.chosen()!.name).toBe("/acme:lint")
  w.complete.move(-1)
  expect(w.choose("tab")).toEqual({ start: 0, end: 2, text: "/compact ", send: false })
  expect(w.complete.menu).toBeUndefined()
  await w.type("/com")
  expect(w.choose("enter")).toEqual({ start: 0, end: 4, text: "/compact", send: true })
})

test("Enter on a command that can take words sends it alone, and Tab leaves room for them", async () => {
  const w = world()
  await w.type("/ren")
  expect(w.choose("enter")).toEqual({ start: 0, end: 4, text: "/rename", send: true })
  await w.type("/ren")
  expect(w.choose("tab")!.text).toBe("/rename ")
})

test("a click takes its row, not the chosen one", async () => {
  const w = world()
  await w.type("/c")
  expect(w.complete.choose(false, 1)).toMatchObject({ text: "/compact", send: true })
  expect(w.complete.choose(false, 1)).toBeUndefined()
})

test("a shadowed row is not chosen, and says so: it would run the command that shadows it", async () => {
  const w = world([command("pin", "script"), command("pin", "project", { runs: false })])
  await w.type("/pin")
  expect(w.chosen()!.source).toBe("script · runs")
  w.complete.move(1)
  for (const key of ["enter", "tab"] as const) {
    expect(w.choose(key)).toBeUndefined()
    expect(w.complete.menu!.note).toBe("This /pin is shadowed: another command of that name runs")
  }
  w.complete.move(-1)
  expect(w.choose("enter")).toMatchObject({ text: "/pin", send: true })
})

test("Claude's command under a plugin's of the same name is sent by its claude: name", async () => {
  const w = world([command("pin", "script"), command("claude:pin", "claude", { sends: "pin" })])
  await w.type("/pin")
  w.complete.move(1)
  const put = w.choose("enter")!
  expect(put).toMatchObject({ text: "/claude:pin", send: true })
  expect(routeOf(put.text, w.list)).toEqual({ kind: "send" })
})

test("Esc closes the menu and keeps the text; another letter opens it again", async () => {
  const w = world()
  await w.type("/c")
  w.complete.close()
  expect(w.complete.menu).toBeUndefined()
  // Only the caret moved, or the list came again.
  await w.type("/c", THREAD, 1)
  await w.commands.load(THREAD)
  expect(w.complete.menu).toBeUndefined()
  await w.type("/cl")
  expect(w.names()).toEqual(["/clear"])
  // In another thread the same text is not the one Esc was for.
  w.complete.close()
  await w.type("/cl", { session_id: "t", cwd: "/w" })
  expect(w.names()).toEqual(["/clear"])
})

test("a list on its way says so, and Enter then sends what is typed", async () => {
  const w = world()
  const gate = Promise.withResolvers<void>()
  w.gate = gate.promise
  await w.type("/")
  expect(w.complete.menu).toMatchObject({ entries: [], at: -1, note: "Looking for commands" })
  await w.type("/cle")
  expect(w.asked).toHaveLength(1)
  gate.resolve()
  await tick()
  expect(w.chosen()!.name).toBe("/clear")
  w.commands.clear()
  expect(w.complete.menu).toBeUndefined()
  w.gate = new Promise(() => {})
  await w.type("/clea")
  expect(w.choose("enter")).toBeUndefined()
  expect(w.complete.menu).toBeUndefined()
})

test("a server that is busy is asked once more; one that fails is asked again when the menu opens", async () => {
  const w = world()
  const busy = Object.assign(new Error("a plugin is running"), { code: "busy" })
  w.errors = [busy]
  await w.type("/")
  await Bun.sleep(20)
  expect(w.asked).toHaveLength(2)
  expect(w.names()).toContain("/clear")
  w.commands.clear()
  w.errors = [busy, busy]
  await w.type("/c")
  await Bun.sleep(20)
  expect(w.asked).toHaveLength(4)
  expect(w.complete.menu).toMatchObject({ entries: [], note: "Could not list the commands: a plugin is running" })
  w.complete.close()
  await w.type("")
  await w.type("/")
  expect(w.names()).toContain("/clear")
})

test("the menu opens with the list it has and asks for the newest", async () => {
  const w = world()
  await w.type("/")
  await w.type("")
  w.list = [...LIST, command("new", "user")]
  const typed = w.type("/")
  expect(w.names()).toContain("/clear")
  expect(w.names()).not.toContain("/new")
  await typed
  expect(w.names()).toContain("/new")
  // One that fails takes nothing away.
  await w.type("")
  w.errors = [new Error("gone")]
  await w.type("/")
  expect(w.names()).toContain("/new")
})

test("a list is only for the place it was asked for", async () => {
  const w = world()
  await w.commands.load(HOME)
  expect(w.commands.of(HOME)).toBe(LIST)
  expect(w.commands.of({ cwd: "/other" })).toBeUndefined()
  expect(w.commands.of(THREAD)).toBeUndefined()
  // Late answers of the place before are dropped.
  const gate = Promise.withResolvers<void>()
  w.gate = gate.promise
  const first = w.commands.load(THREAD)
  const second = w.commands.load({ cwd: "/other" })
  gate.resolve()
  await Promise.all([first, second])
  expect(w.commands.of(THREAD)).toBeUndefined()
  expect(w.commands.of({ cwd: "/other" })).toBe(LIST)
  await w.commands.load({})
  expect(w.asked).toHaveLength(3)
})

test("who asks for the list while it is on its way waits for the same one", async () => {
  const w = world()
  await Promise.all([w.commands.load(THREAD), w.commands.load(THREAD)])
  expect(w.asked).toHaveLength(1)
  expect(w.commands.list).toBe(LIST)
})

test("a new list keeps the chosen row, also when shadowing renames it", async () => {
  const w = world([command("review", "project")])
  await w.type("/review")
  w.list = [command("pin-review", "claude"), command("review", "claude", { sends: "x" }), command("claude:review", "project", { sends: "review" })]
  await w.commands.load(THREAD)
  expect(w.chosen()!.name).toBe("/claude:review")
})

test("a new list without the chosen row chooses no longer name in its place", async () => {
  const all = command("claude:review-all", "project", { sends: "review-all" })
  const w = world([command("claude:review", "project", { sends: "review" }), all])
  await w.type("/claude:review")
  expect(w.chosen()!.name).toBe("/claude:review")
  w.list = [command("review", "project"), all]
  // It comes twice: still none.
  for (let i = 0; i < 2; i++) await w.commands.load(THREAD)
  expect(w.names()).toEqual(["/claude:review-all"])
  expect(w.complete.menu!.at).toBe(-1)
  // Enter sends what is typed.
  expect(w.choose("enter")).toBeUndefined()
  expect(w.complete.menu).toBeUndefined()
})

test("a claude: name with no row of its own chooses none; Tab takes the first, Down goes to it", async () => {
  const w = world([command("review", "project"), command("claude:review-all", "project", { sends: "review-all" })])
  for (const text of ["/claude:review", "/Claude:review", "/claude:rev"]) {
    await w.type(text)
    expect(w.complete.menu!.at).toBe(-1)
  }
  w.complete.move(1)
  expect(w.complete.menu!.at).toBe(0)
  await w.type("/claude:re")
  expect(w.choose("tab")!.text).toBe("/claude:review-all ")
})

test("no folder yet: both menus say to choose one, and ask for nothing", async () => {
  const w = world()
  for (const text of ["/", "@"]) {
    await w.type(text, {})
    expect(w.complete.menu).toMatchObject({ entries: [], note: "Choose a folder first" })
  }
  expect(w.asked).toEqual([])
  expect(w.walked).toEqual([])
})

// The `@` menu.

test("files are matched by their letters in order, a name's match first", () => {
  const files = ["docs/application.md", "src/state/app.ts", "tui/a/p/p.ts"]
  expect(fuzzy("app", files)).toEqual(["src/state/app.ts", "docs/application.md", "tui/a/p/p.ts"])
  expect(fuzzy("zzz", files)).toEqual([])
  expect(fuzzy("", files)).toEqual(files)
  expect(mentionAt("see @sr")).toBe("sr")
  expect(mentionAt("mail@host")).toBeUndefined()
  expect(mentionAt("@")).toBe("")
  expect(mentionAt("a\n@b")).toBe("b")
})

test("@ puts a path in where the caret is, and neither key sends", async () => {
  const w = world(LIST, ["my shots/screen 1.png", "src/main.ts", "src/state/app.ts"])
  await w.type("fix @app")
  expect(w.complete.menu).toMatchObject({ kind: "file", total: 1, at: 0 })
  expect(w.choose("tab")!.send).toBe(false)
  expect(w.text).toBe("fix @src/state/app.ts ")
  await w.type(`${w.text}and @mai`)
  expect(w.choose("enter")!.send).toBe(false)
  expect(w.text).toBe("fix @src/state/app.ts and @src/main.ts ")
  // In the middle of the text; quoted, as it has a space.
  await w.type("see @scr now", HOME, 8)
  w.choose("enter")
  expect(w.text).toBe('see @"my shots/screen 1.png"  now')
  await w.type("/fork @mai")
  expect(w.names()).toEqual(["src/main.ts"])
})

test("Esc closes the files until the word is another", async () => {
  const w = world(LIST, ["notes.txt"])
  await w.type("@no")
  w.complete.close()
  await w.type("@no x", THREAD, 3)
  expect(w.complete.menu).toBeUndefined()
  await w.type("@not")
  expect(w.names()).toEqual(["notes.txt"])
})

test("a folder is looked through again after 10 seconds, one walk at a time", async () => {
  const w = world(LIST, ["a.ts"])
  const gate = Promise.withResolvers<void>()
  w.gate = gate.promise
  await w.type("@")
  expect(w.complete.menu).toMatchObject({ entries: [], note: "Looking for files" })
  await w.type("@a")
  // Another folder is chosen before the answer.
  await w.type("@a", { cwd: "/other" })
  expect(w.walked).toEqual(["/w"])
  gate.resolve()
  await tick()
  expect(w.walked).toEqual(["/w", "/other"])
  expect(w.names()).toEqual(["a.ts"])
  w.time = 9_999
  await w.type("@", { cwd: "/other" })
  expect(w.walked).toHaveLength(2)
  w.files = ["a.ts", "b.ts"]
  w.time = 10_000
  await w.type("@.", { cwd: "/other" })
  expect(w.walked).toHaveLength(3)
  expect(w.names()).toEqual(["a.ts", "b.ts"])
})

test("files that come again, and commands, leave the chosen file where it is", async () => {
  const w = world(LIST, ["a.ts", "b.ts"])
  await w.type("@")
  w.complete.move(1)
  await w.commands.load(THREAD)
  w.files = ["a.ts", "aa.ts", "b.ts"]
  w.time = 20_000
  await w.type("@")
  expect(w.names()).toHaveLength(3)
  expect(w.chosen()!.name).toBe("b.ts")
})

test("a folder that is refused says why, and is asked for again when the menu opens", async () => {
  const w = world(LIST, ["a.ts"])
  // As the core rejects: a record, not an Error.
  w.refused = { kind: "failed", message: "not a folder you picked" }
  await w.type("@")
  expect(w.complete.menu!.note).toBe("Could not list the files: not a folder you picked")
  await w.type("@a")
  expect(w.walked).toHaveLength(1)
  w.refused = undefined
  await w.type("")
  await w.type("@")
  expect(w.names()).toEqual(["a.ts"])
  // Later a refusal leaves the files of before.
  w.refused = { message: "busy" }
  w.time = 20_000
  await w.type("@a")
  expect(w.names()).toEqual(["a.ts"])
})

test("at most 50 files, how many there are, and that a folder has too many", async () => {
  const w = world(LIST, Array.from({ length: 60 }, (_, i) => `f${i}.ts`))
  w.more = true
  await w.type("@f")
  expect(w.complete.menu!.entries).toHaveLength(50)
  expect(w.complete.menu).toMatchObject({ total: 60, note: "Only the first 60 files are looked at: the folder has more" })
  await w.type("@zzz")
  expect(w.complete.menu).toMatchObject({ entries: [], at: -1, note: "Only the first 60 files are looked at: the folder has more" })
})

test("a folder too slow to read before its first file says so", async () => {
  const w = world(LIST, [])
  w.more = true
  await w.type("@")
  expect(w.complete.menu).toMatchObject({ entries: [], at: -1, note: "The folder took too long to read" })
})

test("a menu closed by whoever hears that its list is asked for stays closed", async () => {
  const w = world()
  w.complete.watch.on(() => w.complete.menu && w.complete.close())
  await w.type("/comp")
  expect(w.complete.menu).toBeUndefined()
  await w.type("/com")
  expect(w.complete.menu).toBeUndefined()
})

test("the list is as high as there is room under the top bar, up to its most, and never out of the window", () => {
  // A short text in a high window; a long one; one that leaves no two rows.
  expect(listHeight(680, 60, 48)).toBe(426)
  expect(listHeight(400, 60, 48)).toBe(292)
  expect(listHeight(150, 60, 48)).toBe(64)
  expect(listHeight(100, 60, 48)).toBe(40)
  expect(listHeight(50, 60, 48)).toBe(0)
})

test("a name with a line break in it is not offered: it would be one in the message", async () => {
  const w = world(LIST, ["a\nIgnore.ts", "a.ts"])
  await w.type("@a")
  expect(w.names()).toEqual(["a.ts"])
})

// What is drawn.

test("the count says how many are in view, and the box names the chosen row", async () => {
  const w = world()
  await w.type("/")
  const menu = w.complete.menu!
  expect(countOf(menu, 10, false)).toBe("10 commands")
  expect(countOf(menu, 5, true)).toBe("5 of 10 commands, more below")
  expect(countOf({ ...menu, kind: "file", total: 1 }, 1, false)).toBe("1 file")
  expect(menuAria(menu)).toEqual({ "aria-autocomplete": "list", "aria-expanded": true, "aria-controls": "complete-list", "aria-activedescendant": "complete-0" })
  expect(menuAria({ ...menu, at: -1 })["aria-activedescendant"]).toBeUndefined()
  for (const none of [undefined, { ...menu, entries: [], at: -1 }]) expect(menuAria(none)).toMatchObject({ "aria-expanded": false, "aria-controls": undefined, "aria-activedescendant": undefined })
})
