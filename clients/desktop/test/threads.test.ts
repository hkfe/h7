// The sidebar's groups and lines, the times in it, and the stored chats
// (`chats.list`, `chats_changed`) across drops.

import { expect, test } from "bun:test"

import type { Link } from "../src/connection/link"
import type { Agent, Chat, SessionInfo } from "../src/protocol"
import { agentName, archivedOf, chatTitle, type Group, groupsOf, label, type Line, linesOf, matching, moved, nextTick, type Shown, since, startOf, Threads } from "../src/state/threads"
import { sessionInfo } from "./helpers"

const NOW = 10_000_000

/** Each group's name with its threads' marks and titles. */
const drawn = (sessions: SessionInfo[]) => groupsOf(sessions).map((g) => [g.label, ...g.rows.map((r) => `${r.mark} ${r.title}`)])

const shown = (more: Partial<Shown> = {}): Shown => ({ agents: [], unfolded: false, ...more })

const agent = (n: number, more: Partial<Agent> = {}): Agent => ({
  id: `a${n}`,
  n,
  name: `agent ${n}`,
  kind: "general-purpose",
  state: "running",
  started_at: NOW - 40_000,
  tools: 0,
  tokens: 0,
  todos: [],
  ...more,
})

const CODEX = { id: "codex", name: "Codex" }

const chat = (id: string, more: Partial<Chat> = {}): Chat => ({ id, title: `chat ${id}`, cwd: "/w/api", updated_at: 1, pinned: false, ...more })

/** The lines' keys, the current one with a star. */
const keys = (lines: Line[]) => lines.map((line) => ("current" in line && line.current ? `${line.key}*` : line.key))

test("what needs you is first, the oldest wait on top, then each folder by its latest thread, then the dormant ones", () => {
  const sessions = [
    sessionInfo("1", { title: "old idle", cwd: "/w/api", since_ms: 10 }),
    sessionInfo("2", { title: "gone quiet", cwd: "/w/api", since_ms: 90, dormant: true }),
    sessionInfo("3", { title: "asked late", cwd: "/w/h7", since_ms: 80, busy: true, waiting: true }),
    sessionInfo("4", { title: "running", cwd: "/w/h7", since_ms: 50, busy: true }),
    sessionInfo("5", { title: "asked first", cwd: "/w/api", since_ms: 20, busy: true, waiting: true }),
    sessionInfo("6", { title: "new idle", cwd: "/w/api", since_ms: 60 }),
    sessionInfo("7", { title: "quieter", cwd: "/w/h7", since_ms: 5, dormant: true }),
  ]
  const expected = [
    ["Needs you", "needs asked first", "needs asked late"],
    ["api", "idle new idle", "idle old idle"],
    ["h7", "working running"],
    ["Dormant", "dormant gone quiet", "dormant quieter"],
  ]
  expect(drawn(sessions)).toEqual(expected)
  expect(drawn(sessions.reverse())).toEqual(expected)
  expect(groupsOf([])).toEqual([])
})

test("the archived chats are those no thread has: fifty of them, then a line to all", () => {
  const chats = Array.from({ length: 53 }, (_, i) => chat(`c${i}`, { updated_at: 100 - i }))
  const sessions = [sessionInfo("s", { chat_id: "c0" }), sessionInfo("t", { chat_id: "other", aliases: ["c1"], dormant: true })]
  const archived = archivedOf(sessions, chats)
  expect(archived.rows.map((r) => r.target.chat_id)).toEqual(chats.slice(2, 52).map((c) => c.id))
  expect(archived.rows[0]).toMatchObject({ mark: "dormant", title: "chat c2", since: 98, target: { chat_id: "c2", cwd: "/w/api" } })
  expect(archived.rows[0]!.target).not.toHaveProperty("session_id")
  const lines = linesOf([archived], shown({ opening: { chat_id: "c3", cwd: "/w/api", title: "" } }))
  expect(keys(lines).slice(0, 4)).toEqual(["group:archived", "thread:chat:c2", "thread:chat:c3*", "thread:chat:c4"])
  expect(lines.at(-1)).toEqual({ kind: "all", key: "all", title: "Show all 53" })
  expect(moved(lines, "thread:chat:c51", 1)).toBe("all")
  // They all fit: no such line.
  expect(linesOf([archivedOf(sessions, chats.slice(0, 52))], shown()).at(-1)!.key).toBe("thread:chat:c51")
  expect(archivedOf(sessions, chats.slice(0, 2)).rows).toEqual([])
})

test("a row says what its thread does or asks", () => {
  const note = (more: Partial<SessionInfo>) => groupsOf([sessionInfo("a", more)])[0]!.rows[0]!.note
  expect(note({ waiting: true, busy: true, asks: "Run bun test", action: "Run bun test" })).toBe("asks: Run bun test")
  expect(note({ waiting: true, asks: "Run rm a\u200b " })).toBe("asks: Run rm a<U+200B>")
  expect(note({ waiting: true })).toBe("waiting on you")
  expect(note({ busy: true, action: "Edit src/app.ts" })).toBe("Edit src/app.ts")
  expect(note({ busy: true })).toBe("thinking")
  expect(note({})).toBe("")
  expect(note({ interrupted: true, dormant: true })).toBe("stopped in the middle of a turn")
})

test("a background thread has its plugin's name, and shows that its claude ended until it is dormant", () => {
  const background = { by: "dispatch", name: "dispatch #12", started_at: 1, tools: 0, ended: true }
  const info = sessionInfo("a", { title: "a prompt", background })
  expect(label(info)).toBe("dispatch #12")
  expect(groupsOf([info])[0]!.rows[0]).toMatchObject({ mark: "failed", note: "its claude ended" })
  expect(drawn([{ ...info, dormant: true }])).toEqual([["Dormant", "dormant dispatch #12"]])
})

test("a row opens its thread by both ids", () => {
  const [group] = groupsOf([sessionInfo("a", { chat_id: "c", title: "t", cwd: "/w/api" }), sessionInfo("b")])
  expect(group!.rows[0]!.target).toEqual({ session_id: "a", chat_id: "c", cwd: "/w/api", title: "t" })
  expect(groupsOf([sessionInfo("b")])[0]!.rows[0]!.target).toEqual({ session_id: "b", cwd: "/w", title: "new chat" })
})

test("a folder is named by its last part, and by more of its path where two share it", () => {
  const names = (...folders: string[]) => groupsOf(folders.map((cwd, i) => sessionInfo(String(i), { cwd, since_ms: 100 - i }))).map((g) => g.label)
  expect(names("/w/api", "/w/api/", "/w/h7")).toEqual(["api", "h7"])
  expect(names("/work/api", "/home/api", "/w/h7")).toEqual(["work/api", "home/api", "h7"])
  expect(names("C:\\work\\api", "D:\\work\\api")).toEqual(["C:\\work\\api", "D:\\work\\api"])
  expect(names("/", "C:\\")).toEqual(["/", "C:"])
})

test("the shown thread is the current row, or its subagent, or at once the one being opened", () => {
  const groups = groupsOf([sessionInfo("a", { since_ms: 2, chat_id: "ca" }), sessionInfo("b", { since_ms: 1, chat_id: "cb" })])
  const agents = [agent(1)]
  expect(keys(linesOf(groups, shown({ sessionId: "a", agents })))).toEqual(["group:folder:/w", "thread:a*", "agent:a1", "thread:b"])
  expect(keys(linesOf(groups, shown({ sessionId: "a", agents, viewing: "a1" })))).toEqual(["group:folder:/w", "thread:a", "agent:a1*", "thread:b"])
  // As a chat, from the picker.
  const opening = { chat_id: "cb", cwd: "/w", title: "b" }
  expect(keys(linesOf(groups, shown({ sessionId: "a", agents, viewing: "a1", opening })))).toEqual(["group:folder:/w", "thread:a", "agent:a1", "thread:b*"])
  // The new chat of a thread with none is no other thread without one.
  const bare = groupsOf([sessionInfo("a"), sessionInfo("b")])
  expect(keys(linesOf(bare, shown({ opening: { session_id: "b", cwd: "/w", title: "" } })))).toEqual(["group:folder:/w", "thread:a", "thread:b*"])
})

test("subagents at work come first, and many finished ones fold into one line", () => {
  const groups = groupsOf([sessionInfo("a", { busy: true })])
  const done = (n: number, ended_at: number) => agent(n, { state: "done", ended_at, result: "fine" })
  const few = [done(1, 5), agent(2), done(3, 9), agent(4, { state: "waiting" })]
  const lines = linesOf(groups, shown({ sessionId: "a", agents: few }))
  expect(keys(lines).slice(2)).toEqual(["agent:a2", "agent:a4", "agent:a3", "agent:a1"])
  expect(lines[3]).toMatchObject({ mark: "needs", since: NOW - 40_000 })
  expect(lines[4]).toMatchObject({ mark: "done", note: "fine", since: 9 })

  const many = [...few, done(5, 1), agent(6, { state: "failed", ended_at: 2 })]
  const folded = linesOf(groups, shown({ sessionId: "a", agents: many }))
  expect(keys(folded).slice(2)).toEqual(["agent:a2", "agent:a4", "finished"])
  expect(folded.at(-1)).toMatchObject({ title: "3 done, 1 failed", mark: "failed", open: false })
  const cut = many.map((a) => (a.state === "failed" ? { ...a, result: "stopped" } : a))
  expect(linesOf(groups, shown({ sessionId: "a", agents: cut })).at(-1)).toMatchObject({ title: "3 done, 1 stopped", mark: "done" })
  expect(keys(linesOf(groups, shown({ sessionId: "a", agents: many, viewing: "a5" }))).slice(4)).toEqual(["finished", "agent:a5*"])
  expect(keys(linesOf(groups, shown({ sessionId: "a", agents: many, unfolded: true }))).slice(4)).toEqual(["finished", "agent:a3", "agent:a1", "agent:a6", "agent:a5"])
})

test("a dormant thread shows no subagents", () => {
  const groups = groupsOf([sessionInfo("a", { dormant: true })])
  expect(keys(linesOf(groups, shown({ sessionId: "a", agents: [agent(1)] })))).toEqual(["group:dormant", "thread:a*"])
})

test("the keys move over the rows, not the group names, and stop at the ends", () => {
  const lines = linesOf(groupsOf([sessionInfo("a", { waiting: true }), sessionInfo("b"), sessionInfo("c", { dormant: true })]), shown())
  expect(moved(lines, "thread:a", 1)).toBe("thread:b")
  expect(moved(lines, "thread:b", 1)).toBe("thread:c")
  expect(moved(lines, "thread:c", 1)).toBe("thread:c")
  expect(moved(lines, "thread:b", -Infinity)).toBe("thread:a")
  expect(moved(lines, "thread:b", Infinity)).toBe("thread:c")
  expect(moved(lines, "thread:gone", 1)).toBe("thread:a")
  expect(moved(lines, undefined, -1)).toBe("thread:c")
  expect(moved([], undefined, 1)).toBeUndefined()
})

test("the keys start on a thread that needs you, else on the one after the current", () => {
  const start = (sessionId: string, ...sessions: SessionInfo[]) => startOf(linesOf(groupsOf(sessions), shown({ sessionId })))
  const [a, b] = [sessionInfo("a", { since_ms: 2 }), sessionInfo("b", { since_ms: 1 })]
  expect(start("a", a, { ...b, waiting: true })).toBe("thread:b")
  expect(start("a", { ...a, waiting: true }, b)).toBe("thread:b")
  expect(start("a", a)).toBe("thread:a")
  expect(start("a")).toBeUndefined()
})

test("times count seconds, minutes, hours and days, and tick each second only while one counts them", () => {
  const ago = (ms: number) => since(NOW * 100 - ms, NOW * 100)
  expect([-5, 48_000, 60_000, 3_599_000, 3 * 3_600_000, 86_400_000, 6 * 86_400_000].map(ago)).toEqual(["0s", "48s", "1m", "59m", "3h", "1d", "6d"])
  const lines = (since_ms?: number) => linesOf(groupsOf([sessionInfo("a", { since_ms })]), shown())
  expect(nextTick(lines(NOW - 59_000), NOW)).toBe(1000)
  expect(nextTick(lines(NOW - 60_000), NOW)).toBe(15_000)
  expect(nextTick(lines(), NOW)).toBe(15_000)
})

test("the filter finds a chat by its name, folder or the start of its id", () => {
  const chats = [chat("abc", { name: "Release" }), chat("bcd", { cwd: "/w/Docs" })]
  const found = (filter: string) => matching(chats, filter).map((c) => c.id)
  expect(found(" rel ")).toEqual(["abc"])
  expect(found("docs")).toEqual(["bcd"])
  expect(found("bc")).toEqual(["bcd"])
  expect(found("")).toEqual(["abc", "bcd"])
})

test("the filter finds the chats of an agent by its name", () => {
  const chats = [chat("a", { backend: CODEX }), chat("b"), chat("c", { title: "move to codex" })]
  expect(matching(chats, "codex").map((c) => c.id)).toEqual(["a", "c"])
})

test("each row names the agent of its thread or chat, but for Claude Code", () => {
  const sessions = [
    sessionInfo("asks", { waiting: true, backend: CODEX }),
    sessionInfo("open", { backend: { id: "own", name: "Our\n\u202eagent" } }),
    sessionInfo("claude"),
    sessionInfo("slept", { dormant: true, backend: CODEX }),
  ]
  const rows = [...groupsOf(sessions), archivedOf(sessions, [chat("x", { backend: CODEX }), chat("y")])].flatMap((g) => g.rows)
  expect(rows.map((r) => [r.key, r.backend])).toEqual([["asks", "Codex"], ["claude", ""], ["open", "Our agent"], ["slept", "Codex"], ["chat:x", "Codex"], ["chat:y", ""]])
})

test("a thread on another agent that is a stored chat too has one row", () => {
  const chats = Array.from({ length: 12 }, (_, i) => chat(`c${i}`, { updated_at: 100 - i, backend: CODEX }))
  const sessions = [sessionInfo("s", { chat_id: "c0", backend: CODEX }), sessionInfo("t", { chat_id: "c1", dormant: true, backend: CODEX })]
  const groups = [...groupsOf(sessions), archivedOf(sessions, chats)]
  expect(groups.map((g) => [g.label, g.rows.length, g.all])).toEqual([["w", 1, undefined], ["Dormant", 1, undefined], ["Archived", 10, undefined]])
  expect(groups.at(-1)!.rows.map((r) => r.target.chat_id)).toEqual(chats.slice(2).map((c) => c.id))
})

/** Threads that hold `sessions`, those in `swarms` as swarms. */
function holding(sessions: SessionInfo[], swarms: string[] = []) {
  const threads = new Threads({} as Link, { has: ({ session_id }) => swarms.includes(session_id ?? "") })
  threads.sessionsChanged({ type: "sessions_changed", sessions })
  return threads
}
const rowKeys = (...groups: Group[]) => groups.flatMap((g) => g.rows.map((r) => r.key))

const MIXED = [
  sessionInfo("idle", { since_ms: 9 }),
  sessionInfo("works", { since_ms: 5, busy: true, cwd: "/w/h7" }),
  sessionInfo("asks", { since_ms: 4, busy: true, waiting: true, cwd: "/w/h7" }),
  sessionInfo("sleeps", { since_ms: 8, dormant: true }),
  sessionInfo("swarm-sleeps", { since_ms: 99, dormant: true }),
  sessionInfo("swarm-idle", { since_ms: 90 }),
  sessionInfo("swarm-works", { since_ms: 95, busy: true }),
  sessionInfo("swarm-late", { since_ms: 7, waiting: true }),
  sessionInfo("swarm-first", { since_ms: 6, waiting: true }),
]
const SWARMS = MIXED.map((s) => s.session_id).filter((id) => id.startsWith("swarm"))

test("each thread is a swarm or a thread, not both, and in each section what waits is first", () => {
  const threads = holding(MIXED, SWARMS)
  const side = threads.side("all")
  const swarms = ["swarm-first", "swarm-late", "swarm-works", "swarm-idle", "swarm-sleeps"]
  expect(rowKeys(side.swarms)).toEqual(swarms)
  expect(side.swarms.rows[0]!.mark).toBe("needs")
  expect(side.threads.map((g) => [g.key, ...rowKeys(g)])).toEqual([["needs", "asks"], ["folder:/w", "idle"], ["folder:/w/h7", "works"], ["dormant", "sleeps"]])
  // At work, and not waiting for the user.
  expect(rowKeys(side.progress)).toEqual(["swarm-works", "works"])
  expect(side.archived.rows).toEqual([])
  // What the keys step through is what shows.
  expect(rowKeys(...threads.groups())).toEqual([...swarms, "asks", "idle", "works", "sleeps"])
  expect(holding(MIXED).groups()[0]!.key).toBe("needs")
  expect(holding([]).side("all")).toMatchObject({ swarms: { rows: [] }, threads: [], progress: { rows: [] }, archived: { rows: [] } })
})

test("a filter hides threads only: those that do not wait, or are not in the folder shown last", () => {
  const threads = holding(MIXED, SWARMS)
  const all = threads.side("all")
  expect(rowKeys(...threads.side("needs").threads)).toEqual(["asks"])
  // No folder is known yet.
  expect(threads.side("folder").threads).toEqual([])
  threads.folder = "/w/h7/"
  expect(rowKeys(...threads.side("folder").threads)).toEqual(["asks", "works"])
  threads.folder = "/w"
  expect(rowKeys(...threads.side("folder").threads)).toEqual(["idle", "sleeps"])
  for (const filter of ["needs", "folder"] as const) expect(threads.side(filter)).toMatchObject({ swarms: all.swarms, progress: all.progress })
})

/** A link that keeps each request until the test answers it. */
function world() {
  const asked: { message: Record<string, unknown>; answer: (result: unknown) => void; fail: (error: Error) => void }[] = []
  const link = {
    request: (message: Record<string, unknown>) => new Promise((answer, fail) => asked.push({ message, answer, fail })),
  } as unknown as Link
  const threads = new Threads(link)
  let changes = 0
  threads.watch.on(() => changes++)
  return { threads, asked, changes: () => changes, ids: () => threads.chats?.map((c) => c.id) }
}

test("the chats are asked for once at a time, and are there pinned first, then newest", async () => {
  const { threads, asked, ids, changes } = world()
  threads.folder = "/w/api"
  const first = threads.loadChats()
  const second = threads.loadChats()
  expect(asked.map((a) => a.message)).toEqual([{ type: "chats.list", cwd: "/", scope: "all" }])
  asked[0]!.answer({ chats: [chat("old"), chat("new", { updated_at: 9 }), chat("pin", { pinned: true, updated_at: 0 })] })
  await Promise.all([first, second])
  expect(ids()).toEqual(["pin", "new", "old"])
  expect(threads.chatsListed).toBe(true)
  expect(changes()).toBe(1)
  void threads.loadChats()
  expect(asked).toHaveLength(2)
})

test("a refused chats.list says why, keeps the chats known and never rejects", async () => {
  const { threads, asked, ids } = world()
  const refused = threads.loadChats()
  asked[0]!.fail(new Error("not allowed"))
  await refused
  expect([threads.chats, threads.chatsProblem, threads.chatsListed]).toEqual([undefined, "not allowed", false])
  const loaded = threads.loadChats()
  asked[1]!.answer({ chats: [chat("a")] })
  await loaded
  expect([ids(), threads.chatsProblem]).toEqual([["a"], undefined])
})

test("a renamed or pinned chat takes its place, also when it changed while the list was on its way", async () => {
  const { threads, asked, ids } = world()
  // Nothing to keep yet.
  threads.chatChanged({ type: "chats_changed", chat: chat("b", { name: "early" }) })
  expect(threads.chats).toBeUndefined()
  const loaded = threads.loadChats()
  threads.chatChanged({ type: "chats_changed", chat: chat("a", { pinned: true }) })
  asked[0]!.answer({ chats: [chat("a"), chat("b", { updated_at: 5 })] })
  await loaded
  expect(ids()).toEqual(["a", "b"])
  const before = threads.chats
  threads.chatChanged({ type: "chats_changed", chat: chat("a", { name: "renamed" }) })
  expect(ids()).toEqual(["b", "a"])
  expect(threads.chats).not.toBe(before)
  expect(threads.chats![1]!.name).toBe("renamed")
  threads.chatChanged({ type: "chats_changed", chat: chat("c", { updated_at: 7 }) })
  expect(ids()).toEqual(["c", "b", "a"])
})

test("a list asked for before a drop does not count after it, and the next connection asks anew", async () => {
  const { threads, asked, ids } = world()
  const before = threads.loadChats()
  threads.lost()
  const after = threads.loadChats()
  expect(asked).toHaveLength(2)
  asked[0]!.answer({ chats: [chat("old")] })
  await before
  expect([threads.chats, threads.chatsListed]).toEqual([undefined, false])
  // Still the one on its way: the first one's end did not clear it.
  void threads.loadChats()
  expect(asked).toHaveLength(2)
  asked[1]!.answer({ chats: [chat("new")] })
  await after
  expect(ids()).toEqual(["new"])
  threads.lost()
  expect([ids(), threads.chatsListed]).toEqual([["new"], false])
})

test("a chat is on the agent its thread is on now, whichever was heard of first, and stays on it once the thread is gone", async () => {
  const { threads, asked } = world()
  const agents = () => threads.chats?.map((c) => [c.id, c.backend?.name])
  const says = (rev: number, more: Partial<SessionInfo>) => threads.sessionsChanged({ type: "sessions_changed", sessions: [sessionInfo("s", { rev, ...more })] })
  const loaded = threads.loadChats()
  says(1, { chat_id: "a", backend: CODEX })
  // Read before the other agent took over.
  asked[0]!.answer({ chats: [chat("a"), chat("b")] })
  await loaded
  expect(agents()).toEqual([["a", "Codex"], ["b", undefined]])
  // Back on Claude Code, then on Codex under another id.
  says(2, { chat_id: "a" })
  expect(agents()).toEqual([["a", undefined], ["b", undefined]])
  says(3, { chat_id: "new", aliases: ["a"], backend: CODEX })
  expect(agents()).toEqual([["a", "Codex"], ["b", undefined]])
  threads.chatChanged({ type: "chats_changed", chat: chat("a", { name: "renamed" }) })
  expect(threads.chats!.find((c) => c.id === "a")).toMatchObject({ name: "renamed", backend: CODEX })
  // The list is another one only when something in it is.
  const before = threads.chats
  says(4, { chat_id: "new", aliases: ["a"], backend: CODEX, busy: true })
  expect(threads.chats).toBe(before)
  threads.sessionsChanged({ type: "sessions_changed", sessions: [], removed: ["s"] })
  expect(agents()).toContainEqual(["a", "Codex"])
})

test("a thread that changed agent and is then renamed has one chat, its new one", async () => {
  const { threads, asked } = world()
  const loaded = threads.loadChats()
  asked[0]!.answer({ chats: [chat("first"), chat("other")] })
  await loaded
  threads.sessionsChanged({ type: "sessions_changed", sessions: [sessionInfo("s", { chat_id: "second", aliases: ["first"], backend: CODEX })] })
  threads.chatChanged({ type: "chats_changed", chat: chat("second", { name: "renamed", backend: CODEX }) })
  expect(threads.chats!.map((c) => c.id).sort()).toEqual(["other", "second"])
})

test("a chat is opened as the thread that has it, else by its own id", () => {
  const { threads } = world()
  threads.sessionsChanged({ type: "sessions_changed", sessions: [sessionInfo("s", { chat_id: "now", aliases: ["before"], title: "t" })] })
  const held = { session_id: "s", chat_id: "now", cwd: "/w", title: "t" }
  expect(threads.chatTarget(chat("now"))).toEqual(held)
  expect(threads.chatTarget(chat("before"))).toEqual(held)
  expect(threads.chatTarget(chat("c", { name: "named" }))).toEqual({ chat_id: "c", cwd: "/w/api", title: "named" })
  expect(threads.chatTarget(chat("c", { cwd: "" })).cwd).toBe("")
  // Also once a thread was shown: the core knows the chat by no folder.
  threads.folder = "/w"
  expect(threads.chatTarget(chat("c", { cwd: "" })).cwd).toBe("")
})

test("the home screen lists four chats of the folder shown last, or of every folder", () => {
  const { threads } = world()
  expect(threads.recent()).toEqual({ inFolder: false, chats: [] })
  threads.chats = [1, 2, 3, 4, 5].map((n) => chat(`c${n}`, { cwd: n % 2 ? "/w/api" : "/w/h7/" }))
  const recent = () => [threads.recent().inFolder, ...threads.recent().chats.map((c) => c.id)]
  expect(recent()).toEqual([false, "c1", "c2", "c3", "c4"])
  threads.folder = "/w/h7"
  expect(recent()).toEqual([true, "c2", "c4"])
  threads.folder = "/elsewhere"
  expect(recent()[0]).toBe(false)
})

test("a name that would turn the row around, or break it, reads in its own order; what is sent stays as it was", () => {
  const cwd = "/w/\u202eppa"
  const [group] = groupsOf([sessionInfo("s", { title: "\u202eexe.txt\nmore", cwd })])
  expect([group!.label, group!.rows[0]!.title]).toEqual(["ppa", "exe.txt more"])
  expect(group!.rows[0]!.target).toMatchObject({ cwd, title: "exe.txt more" })
  expect(chatTitle(chat("c", { title: "\u2066a\u2069" }))).toBe("a")
  const agent = { id: "a", n: 1, name: "\u202eaudit", kind: "", state: "running" as const, action: "Run \u202ex", started_at: 0, tools: 0, tokens: 0, todos: [] }
  const line = linesOf([group!], { sessionId: "s", agents: [agent], unfolded: false }).at(-1)
  expect(line).toMatchObject({ title: "audit", note: "Run <U+202E>x" })
})

test("a thread's agent is said as the server names it, and as Claude Code only where no model says otherwise", () => {
  expect(agentName({ backend: { id: "codex", name: "Codex CLI" }, model: "gpt-5.2-codex" })).toBe("Codex CLI")
  expect(agentName({ model: "claude-opus-5-5" })).toBe("Claude Code")
  expect(agentName({})).toBe("Claude Code")
  expect(agentName({ model: "gpt-5.2-codex" })).toBe("")
})
