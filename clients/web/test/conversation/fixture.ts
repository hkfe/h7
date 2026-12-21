// A real-looking conversation for the lane's tests and its screenshots:
// a thread with thinking, reads, a search, an edit, a test run with long
// output, todos and a Markdown answer; one thread at work and one waiting.

import type { MockScript, MockThread } from "../../mock/gateway"
import type { Event, SessionInfo } from "../../src/protocol"

export const CWD = "/home/you/h7"

function session(id: string, title: string, extra: Partial<SessionInfo> = {}): SessionInfo {
  return {
    session_id: id,
    rev: 1,
    chat_id: `chat-${id}`,
    title,
    pinned: false,
    cwd: CWD,
    model: "opus",
    mode: "default",
    busy: false,
    waiting: false,
    attached_clients: 0,
    ...extra,
  }
}

const OLD = `export async function reconnect(client: Client) {
  await sleep(100)
  return client.connect()
}`

const NEW = `export async function reconnect(client: Client) {
  // The server may still be starting: wait for its hello, not a fixed time.
  await client.waitForHello({ timeoutMs: 5_000 })
  return client.connect()
}`

const TEST_OUTPUT = [
  "> h7-tui@0.4.0 test",
  "> vitest run test/reconnect.test.ts",
  "",
  " RUN  v5.1.2 /home/you/h7/clients/tui",
  "",
  " ✓ test/reconnect.test.ts > reconnects after the server restarts 412ms",
  " ✓ test/reconnect.test.ts > reads the open thread again 96ms",
  " ✓ test/reconnect.test.ts > keeps the draft while reconnecting 41ms",
  " ✓ test/reconnect.test.ts > waits for hello before sending 188ms",
  " ✓ test/reconnect.test.ts > backs off 250, 500, 1000, 2000 then 5000 ms 22ms",
  " ✓ test/reconnect.test.ts > stops on a refused token 9ms",
  " ✓ test/reconnect.test.ts > does not start a stopped server 31ms",
  " ✓ test/reconnect.test.ts > says why it gave up 6ms",
  "",
  " Test Files  1 passed (1)",
  "      Tests  8 passed (8)",
  "   Start at  10:42:17",
  "   Duration  1.31s",
].join("\n")

const ANSWER = `Fixed. The test was flaky because \`reconnect()\` slept a fixed **100 ms** and then assumed the server was up. On Windows the named pipe takes longer to appear after a restart, so the first connect sometimes hit nothing.

### What changed

- \`reconnect()\` now waits for the server's \`hello_ok\` (up to 5 s) instead of sleeping.
- The test asserts on the hello, not on timing, so it no longer depends on the machine.

\`\`\`ts
await client.waitForHello({ timeoutMs: 5_000 })
\`\`\`

All 8 tests in \`reconnect.test.ts\` pass. Want me to run the whole TUI suite on Windows in CI as well?`

export const MAIN: Event[] = [
  { kind: "user", text: "reconnect.test.ts fails about one run in five on Windows. Can you find out why and fix it?" },
  { kind: "thinking", id: "th1", text: "The failure is timing-related and Windows-only, so the pipe is the first suspect. Read the test and the reconnect code first.", duration_ms: 3400 },
  { kind: "text", text: "Let me look at the test and the code it exercises." },
  { kind: "tool_call", id: "t1", name: "Read", input: { file_path: `${CWD}/clients/tui/test/reconnect.test.ts` } },
  { kind: "tool_result", id: "t1", output: Array.from({ length: 84 }, (_, i) => `${i + 1}\tline ${i + 1}`).join("\n"), is_error: false },
  { kind: "tool_call", id: "t2", name: "Grep", input: { pattern: "sleep\\(", path: `${CWD}/clients/tui/src` } },
  { kind: "tool_result", id: "t2", output: "src/connection/link.ts:41:  await sleep(100)\nsrc/ui/clock.ts:12:  await sleep(ms)", is_error: false },
  { kind: "todos", todos: [
    { content: "Find where reconnect waits", status: "completed" },
    { content: "Wait for hello instead of sleeping", status: "completed" },
    { content: "Run the reconnect tests", status: "completed" },
  ] },
  { kind: "text", text: "`link.ts` sleeps 100 ms and then connects. That is the race: on Windows the pipe can appear later than that." },
  { kind: "tool_call", id: "t3", name: "Edit", input: { file_path: `${CWD}/clients/tui/src/connection/link.ts`, old_string: OLD, new_string: NEW } },
  { kind: "tool_result", id: "t3", output: "The file has been updated.", is_error: false },
  { kind: "tool_call", id: "t4", name: "Bash", input: { command: "npm test -- test/reconnect.test.ts", description: "Run the reconnect tests" } },
  { kind: "tool_result", id: "t4", output: TEST_OUTPUT, is_error: false },
  { kind: "text", text: ANSWER },
  { kind: "turn_ended", usage: {}, cost_usd: 0.21, duration_ms: 48_200, context_used: 41_000, context_window: 200_000 },
]

const now = Date.now()

export const THREADS: MockThread[] = [
  { session: session("s1", "Fix the flaky reconnect test", { since_ms: now - 2 * 60_000 }), transcript: MAIN },
  {
    session: session("s2", "Add a dark theme preview to the settings form", { busy: true, since_ms: now - 30_000 }),
    transcript: [
      { kind: "user", text: "Add a preview of each theme to the settings form." },
      { kind: "status", mode: "default", busy: true },
    ],
  },
  {
    session: session("s3", "Release notes for 0.5.0", { waiting: true, since_ms: now - 5 * 60_000 }),
    transcript: [{ kind: "user", text: "Draft the 0.5.0 release notes from the changelog." }],
  },
  { session: session("s4", "Why is cargo build slow on CI?", { since_ms: now - 3 * 3600_000 }), transcript: [{ kind: "user", text: "Why is cargo build slow on CI?" }, { kind: "text", text: "Mostly the cache misses: the key includes the lockfile hash." }] },
]

/** A reply that streams: thinking, words in pieces, a running command, then the end. */
export const STREAM: Event[] = [
  { kind: "status", mode: "default", busy: true },
  { kind: "thinking_delta", text: "Check the " },
  { kind: "thinking_delta", text: "build first." },
  { kind: "thinking", id: "th9", text: "Check the build first.", duration_ms: 1200 },
  { kind: "text_delta", text: "Running the " },
  { kind: "text_delta", text: "**build**." },
  { kind: "text", text: "Running the **build**." },
  { kind: "tool_call", id: "b1", name: "Bash", input: { command: "npm run build" } },
  { kind: "tool_output", id: "b1", text: "vite v8.4.4 building for production...\n" },
  { kind: "tool_result", id: "b1", output: "vite v8.4.4 building for production...\n✓ 42 modules transformed.\n", is_error: false },
  { kind: "text", text: "You said: $TEXT" },
  { kind: "turn_ended", usage: {}, cost_usd: 0, duration_ms: 3100, context_used: 1000, context_window: 200_000 },
  { kind: "status", mode: "default", busy: false },
]

export const SCRIPT: MockScript = { cwd: CWD, threads: THREADS, ui: [{ kind: "theme", name: "ember", colors: {} }], reply: STREAM }
