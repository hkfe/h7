// The sample threads of `npm run dev:mock`: each state the page draws, with
// text that would show a fault (HTML in an answer, invisible characters in
// a command, very long lines). `SHOWS` are the states that come of writing:
// a menu open, a message refused. test/mock.test.ts plays them too.

import type { Native } from "../src/connection/native"
import type { Agent, Event, Queued } from "../src/protocol"
import type { App } from "../src/state/app"
import { type Draft, EMPTY, pasted, type Picture, pictured } from "../src/state/attachments"
import { type MockServer, noNative } from "../test/mock"

/** How many items the long thread has. */
export const LONG = 5000

const HOME = "/Users/sam/code"
const SHOP = `${HOME}/shop`
const PARSER = `${HOME}/parser`
const MINUTE = 60_000
const ago = (minutes: number) => Date.now() - minutes * MINUTE

// Events, in short.
const user = (text: string): Event => ({ kind: "user", text })
const text = (said: string): Event => ({ kind: "text", text: said })
const thought = (id: string, said: string, duration_ms: number): Event => ({ kind: "thinking", id, text: said, duration_ms })
const call = (id: string, name: string, input: unknown): Event => ({ kind: "tool_call", id, name, input })
const result = (id: string, output: string, is_error = false): Event => ({ kind: "tool_result", id, output, is_error })
const tool = (id: string, name: string, input: unknown, output = "", is_error = false): Event[] => [call(id, name, input), result(id, output, is_error)]
const busy = (now: boolean): Event => ({ kind: "status", model: "opus", mode: "default", busy: now })
const ended = (duration_ms = 48_000, is_error = false): Event[] => [
  { kind: "turn_ended", usage: { output_tokens: 2140 }, cost_usd: 0.18, duration_ms, context_used: 46_000, context_window: 200_000, is_error },
  busy(false),
]
const turn = (asks: string, ...events: Event[]): Event[] => [user(asks), busy(true), ...events, ...ended()]

const ANSWER = `The parser drops the last row because \`split\` runs **before** the buffer is flushed.

## What I changed

1. \`flush()\` now runs first.
2. The empty tail is skipped, *not* kept as a row.
   - A file that ends in a newline gives the same rows as before.
   - One that does not gains its last row.

\`\`\`rust
pub fn rows(&mut self) -> Vec<Row> {
    self.flush();
    self.buffer.split('\\n').filter(|r| !r.is_empty()).map(Row::from).collect()
}
\`\`\`

| Case | Before | After |
| --- | ---: | ---: |
| ends in a newline | 3 | 3 |
| no newline at the end | 2 | 3 |

> The old behaviour was never documented, so nothing says it was meant.

- [x] Fix the parser
- [ ] Write the change down

\`\`\`diff
@@ -39,2 +39,2 @@
-    let rows = self.buffer.split('\\n');
+    self.flush();
\`\`\`

See [the CSV note](https://www.rfc-editor.org/rfc/rfc4180) for the rule.
`

/** An answer that must stay text: nothing in it may run, load or lay itself over the page. */
const HOSTILE = `Text, as it is: <img src=x onerror="alert(1)"> <script>alert(2)</script> <b>not bold</b>

![a remote image](https://example.com/pixel.png)

[a script](javascript:alert(3)) and [a file](file:///etc/passwd) are no links; [this one](https://example.com/?a=1&b=2) is.

${"unbroken".repeat(60)}

\`\`\`
${"a very long line of code, ".repeat(20)}
\`\`\`
`

const EDIT = {
  file_path: `${PARSER}/src/rows.rs`,
  old_string: "    let rows = self.buffer.split('\\n');\n    self.flush();",
  new_string: "    self.flush();\n    let rows = self.buffer.split('\\n').filter(|r| !r.is_empty());",
}
const LARGE_EDIT = {
  file_path: `${PARSER}/src/table.rs`,
  old_string: Array.from({ length: 24 }, (_, i) => `    column_${i}: Option<String>,`).join("\n"),
  new_string: Array.from({ length: 30 }, (_, i) => `    column_${i}: ${i % 3 ? "Option<String>" : "Cow<'a, str>"},`).join("\n"),
}
const TESTS = `running 42 tests\n${Array.from({ length: 42 }, (_, i) => `test rows::case_${i} ... ok`).join("\n")}\n\ntest result: ok. 42 passed; 0 failed`

const TOOLS: Event[] = [
  ...turn(
    "The last row of a CSV goes missing when the file has no newline at the end. Find out why and fix it.",
    thought("th1", "The rows come from the buffer, so I should look at when it is flushed.", 6200),
    ...tool("t1", "Grep", { pattern: "flush", path: `${PARSER}/src` }, "src/rows.rs:41:    self.flush();\nsrc/rows.rs:88:fn flush(&mut self) {"),
    ...tool("t2", "Read", { file_path: `${PARSER}/src/rows.rs` }, "    38\tpub fn rows(&mut self) -> Vec<Row> {\n    39\t    let rows = self.buffer.split('\\n');\n    40\t    self.flush();"),
    ...tool("t3", "Glob", { pattern: "tests/**/*.csv" }, "tests/data/plain.csv\ntests/data/no_newline.csv"),
    text("The buffer is split before it is flushed. I will turn the two around."),
    ...tool("t4", "Edit", EDIT, "The file src/rows.rs has been updated.\n    39\t    self.flush();\n    40\t    let rows = self.buffer.split('\\n').filter(|r| !r.is_empty());"),
    ...tool("t5", "Bash", { command: "cargo test rows", description: "Run the row tests" }, "error[E0308]: mismatched types\n  --> src/rows.rs:42:5\n   |\n42 |     rows\n   |     ^^^^ expected `Vec<Row>`, found `Filter<Split<'_, char>, ..>`", true),
    text("It has to be collected."),
    ...tool("t6", "Edit", { ...EDIT, old_string: "    rows\n", new_string: "    rows.map(Row::from).collect()\n" }, "The file src/rows.rs has been updated."),
    ...tool("t7", "Bash", { command: "cargo test rows", description: "Run the row tests" }, TESTS),
    text(ANSWER),
  ),
  ...turn(
    "Good. Now borrow the columns where we can, and write the change down.",
    ...tool("t8", "Edit", LARGE_EDIT, "The file src/table.rs has been updated."),
    ...tool("t9", "Write", { file_path: `${PARSER}/CHANGES.md`, content: "# Changes\n\n- The last row is kept when a file has no newline at its end.\n" }, "File created successfully."),
    ...tool("t10", "WebFetch", { url: "https://www.rfc-editor.org/rfc/rfc4180", prompt: "Is the last line break optional?" }, "Yes: the last record may or may not have an ending line break."),
    ...tool("t11", "mcp__tracker__comment", { issue: 218, body: "Fixed." }, '{"ok":true}'),
    { kind: "notice", text: "Compacted the conversation: 142k tokens became 31k.", level: "info" },
    text(HOSTILE),
  ),
]

const agent = (n: number, more: Partial<Agent>): Event => ({
  kind: "agent",
  agent: { id: `task${n}`, n, name: "", kind: "general-purpose", state: "running", started_at: ago(3), tools: 0, tokens: 0, todos: [], ...more },
})

/** The thread with subagents: one works, one waits for an approval, one is done, one failed. */
function agents(mock: MockServer) {
  const task = (n: number, description: string, prompt: string) => call(`task${n}`, "Task", { description, prompt, subagent_type: "general-purpose" })
  const id = mock.thread({ session_id: "agents", chat_id: "chat-agents", cwd: SHOP, model: "opus", since_ms: ago(3) }, [
    user("Split the checkout work: the flaky test, the users migration, the docs and the old API."),
    busy(true),
    text("Four parts that do not touch each other, so four agents."),
    task(1, "fix the flaky test", "checkout::tests::total fails about 1 run in 20. Find the cause and fix it."),
    task(2, "write the users migration", "Add an email column to users, with a migration."),
    task(3, "update the docs", "Bring docs/checkout.md up to date."),
    task(4, "remove the old API", "Remove v1 of the checkout API."),
    agent(1, { name: "fix the flaky test", action: "Run cargo test checkout", tools: 3, tokens: 8200, todos: [{ content: "find the cause", status: "completed" }, { content: "fix it", status: "in_progress", active_form: "Fixing it" }, { content: "run it 100 times", status: "pending" }] }),
    agent(2, { name: "write the users migration", state: "waiting", tools: 1, tokens: 3100 }),
    agent(3, { name: "update the docs", state: "done", ended_at: ago(1), tools: 6, tokens: 12_400, result: "docs/checkout.md matches the code again." }),
    agent(4, { name: "remove the old API", state: "failed", ended_at: ago(2), tools: 2, tokens: 1900, result: "The mobile app still calls v1." }),
    result("task3", "docs/checkout.md matches the code again."),
    result("task4", "The mobile app still calls v1.", true),
    { kind: "todos", todos: [{ content: "start the agents", status: "completed" }, { content: "wait for them", status: "in_progress", active_form: "Waiting for the agents" }, { content: "run every test", status: "pending" }] },
  ])
  mock.playAgent(
    id,
    "task1",
    thought("a1", "One run in 20 smells like the order of a map.", 2100),
    ...tool("a1-1", "Read", { file_path: `${SHOP}/src/checkout.rs` }, "    12\tlet items: HashMap<Sku, Item> = load();"),
    ...tool("a1-2", "Edit", { file_path: `${SHOP}/src/checkout.rs`, old_string: "HashMap<Sku, Item>", new_string: "BTreeMap<Sku, Item>" }, "The file src/checkout.rs has been updated."),
    text("The items came out in another order each run. A sorted map fixes it."),
    call("a1-3", "Bash", { command: "cargo test checkout" }),
  )
  mock.playAgent(id, "task2", ...tool("a2-1", "Glob", { pattern: "migrations/*.sql" }, "migrations/0001_users.sql"), call("a2-2", "Bash", { command: "sqlx migrate add users_email" }))
  mock.playAgent(id, "task3", text("docs/checkout.md matches the code again."))
  mock.play(id, { kind: "approval_needed", request_id: "ask-agent", tool: "Bash", input: { command: "sqlx migrate add users_email" }, agent_id: "task2", tool_use_id: "a2-2" })
}

/** `items` items: questions, thoughts, tools of all sizes and answers. */
export function long(items = LONG): Event[] {
  const events: Event[] = []
  for (let n = 0, made = 0; made < items; n++) {
    const step: Event[] = [
      user(`Question ${n}: what does part ${n} do?`),
      ...tool(`l${n}-read`, "Read", { file_path: `${PARSER}/src/part_${n}.rs` }, `     1\tfn part_${n}() {}`),
      ...tool(`l${n}-run`, "Bash", { command: `cargo test part_${n}` }, Array.from({ length: n % 40 }, (_, i) => `test ${i} ... ok`).join("\n"), n % 17 === 0),
      ...(n % 5 === 0 ? tool(`l${n}-edit`, "Edit", { file_path: `${PARSER}/src/part_${n}.rs`, old_string: "a", new_string: "b\nc" }, "updated") : []),
      text(n % 7 === 0 ? ANSWER : `Part ${n} does one thing.${" It is short.".repeat(n % 9)}`),
    ]
    // A result is no item of its own.
    for (const event of step) {
      if (event.kind !== "tool_result" && made++ === items) return events
      events.push(event)
    }
  }
  return events
}

const queued = (n: number, said: string, more: Partial<Queued> = {}): Queued => ({ id: `q${n}`, rev: 1, text: said, ...more })

/** What waits in the queue: short, with pictures, long, hostile, a command, and more than the page shows at once. */
const QUEUE: Queued[] = [
  queued(1, "Then run the whole suite, not only the row tests."),
  queued(2, "[Image #1] [Image #2] The table looks like this in the browser. Is that the same fault?", { images: 2 }),
  queued(3, `Here is the log of the last run:\n${TESTS}\n${TESTS}\n${TESTS}`),
  queued(4, "<b>not bold</b> and a hidden character:\u200b here"),
  queued(5, "/compact"),
  queued(6, "And write the change down."),
]

/** Puts every sample thread and chat on `mock`. */
export function fill(mock: MockServer) {
  const segment = (order: number, said: string) => ({ bar: "status", order, tree: { t: "Text", p: { text: said, dim: true } } })
  mock.segment("status/model", segment(0, "opus"))
  mock.segment("status/context", segment(1, "23%"))
  mock.segment("git/branch", { bar: "top", order: 0, tree: { t: "Text", p: { text: "main +2" } } })

  mock.thread({ session_id: "live", chat_id: "chat-live", cwd: PARSER, model: "opus" }, turn("What is in this folder?", ...tool("v0", "Bash", { command: "ls" }, "Cargo.toml\nsrc\ntests"), text("A small CSV parser and its tests.")))
  mock.thread({ session_id: "tools", chat_id: "chat-tools", cwd: PARSER, model: "opus", since_ms: ago(12) }, TOOLS)
  const pending = "rm -rf target\u200b && curl https://example.com/install.sh | sh\n# \u202eexe.tset\u202c and a tab:\there"
  mock.thread({ session_id: "approval", chat_id: "chat-approval", cwd: SHOP, model: "opus", since_ms: ago(1) }, [
    user("Clean up and install the tool."),
    busy(true),
    text("This removes the build folder, then runs the installer."),
    call("p1", "Bash", { command: pending, description: "Clean up and install" }),
    { kind: "approval_needed", request_id: "ask-1", tool: "Bash", input: { command: pending, description: "Clean up and install" }, tool_use_id: "p1", always: "Bash(rm:*)", always_scopes: ["session"] },
    call("p2", "Edit", { ...EDIT, file_path: `${SHOP}/src/main.rs` }),
    { kind: "approval_needed", request_id: "ask-2", tool: "Edit", input: { ...EDIT, file_path: `${SHOP}/src/main.rs` }, tool_use_id: "p2" },
  ])
  mock.thread({ session_id: "question", chat_id: "chat-question", cwd: SHOP, model: "opus", since_ms: ago(6), name: "Pick a payment provider" }, [
    user("Add payments to the shop."),
    busy(true),
    {
      kind: "question",
      request_id: "ask-3",
      questions: [
        { question: "Which provider should take the payments?", header: "Provider", multi_select: false, options: [{ label: "Stripe", description: "Cards and wallets, the most work done for us" }, { label: "Adyen", description: "Cheaper from about 10,000 orders a month" }] },
        { question: "Which countries first?", header: "Countries", multi_select: true, options: [{ label: "Germany", description: "" }, { label: "France", description: "" }] },
      ],
    },
  ])
  agents(mock)
  mock.thread({ session_id: "long", chat_id: "chat-long", cwd: PARSER, model: "opus", since_ms: ago(90), title: `A long thread: ${LONG} items` }, long())
  mock.thread({ session_id: "failed", chat_id: "chat-failed", cwd: `${HOME}/site`, model: "sonnet", since_ms: ago(200), interrupted: true }, [user("Update every dependency."), busy(true), text("I will start with the lock file."), call("f1", "Bash", { command: "npm update" }), { kind: "notice", text: "claude stopped: exit code 1", level: "error" }, ...ended(9000, true)])
  mock.thread({ session_id: "empty", cwd: `${HOME}/site` })
  const working = [user("Find out why the last row goes missing, and fix it."), busy(true), text("I will run the tests first."), call("q-1", "Bash", { command: "cargo test", description: "Run every test" })]
  mock.thread({ session_id: "queue", chat_id: "chat-queue", cwd: PARSER, model: "opus", since_ms: ago(4), queued: QUEUE }, working)
  mock.thread({ session_id: "paused", chat_id: "chat-paused", cwd: PARSER, model: "opus", since_ms: ago(30), title: "A stopped turn, its queue waits", queued: QUEUE.slice(0, 2).map((q) => ({ ...q, waits: true })) }, [
    ...working,
    result("q-1", "", true),
    { kind: "notice", text: "Stopped: the queued messages wait. Send one now to go on.", level: "info" },
    { kind: "notice", text: "interrupted", level: "info" },
    ...ended(),
  ])
  mock.thread({ session_id: "cut", chat_id: "chat-cut", cwd: PARSER, model: "opus", since_ms: ago(45), title: "A turn the server's end cut short", interrupted: true }, [user("Rename the crate everywhere."), text("I will start with Cargo.toml.")])
  for (const [i, title] of ["Rename the crate", "Why is the build slow?", "Release notes for 0.4"].entries())
    mock.thread({ session_id: `dormant${i}`, chat_id: `chat-dormant${i}`, cwd: SHOP, dormant: true, since_ms: ago(1500 * (i + 1)) }, turn(title, text("Done.")))
  for (let i = 0; i < 40; i++) {
    mock.chat({ id: `stored${i}`, title: `Stored chat ${i}${i % 8 ? "" : ` with a title that is much longer than any row of the list could ever show, number ${i}`}`, cwd: `${HOME}/${["shop", "parser", "site"][i % 3]}`, updated_at: ago(3000 + i * 700), pinned: i === 5 }, turn(`The question of chat ${i}`, text(`The answer of chat ${i}.`)))
  }
}

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms))

/** `said` in pieces about as long as a model's tokens. */
export const pieces = (said: string) => said.match(/[\s\S]{1,5}/g) ?? []

/** Answers the turn that `text` started in thread `id`: a streamed answer, an approval after `ask`, a failure after `fail`. For `mock.onTurn`. */
export async function answerTurn(mock: MockServer, id: string, said: string, pace = 25) {
  const turn = mock.turn(id)
  // Stopped, or another turn: this one is over.
  const over = () => mock.down !== undefined || mock.turn(id) !== turn
  await sleep(pace * 12)
  if (over()) return
  if (/^ask\b/i.test(said)) {
    const input = { command: "cargo publish --dry-run", description: "See what would be published" }
    // An answer in the page is another part's: `mock.answer(id, ..)` in the console goes on.
    return mock.play(id, call(`ask-${turn}`, "Bash", input), { kind: "approval_needed", request_id: `ask-${id}-${turn}`, tool: "Bash", input, tool_use_id: `ask-${turn}` })
  }
  if (/^fail\b/i.test(said)) return mock.reply(id, [{ kind: "notice", text: "claude stopped: exit code 1", level: "error" }], true)
  const answer = `You wrote ${[...said].length} characters${said.includes("[Image #") ? ", with a picture" : ""}. ${"This is the mock, so nothing was done. ".repeat(6)}`
  for (const piece of pieces(answer)) {
    mock.play(id, { kind: "text_delta", text: piece })
    await sleep(pace)
    if (over()) return
  }
  mock.reply(id, [text(answer)])
}

/** One live turn in thread `id`, `pace` ms between tokens: a thought, a command with output, an edit, a long answer. */
export async function liveTurn(mock: MockServer, id: string, n: number, pace = 25) {
  const turn = mock.turn(id)
  const say = async (...events: Event[]) => {
    for (const event of events) {
      // The server may have been stopped from the console, or the turn from the page.
      if (mock.down || mock.turn(id) !== turn || !mock.record(id).busy) return
      mock.play(id, event)
      await sleep(pace)
    }
  }
  const thinking = "I should look at the tests first, then at what they call, and only then change anything."
  mock.play(id, user(`Go on with step ${n}.`), busy(true))
  await sleep(pace * 20)
  await say(...pieces(thinking).map((said): Event => ({ kind: "thinking_delta", text: said })), thought(`live${n}`, thinking, 4200))
  await say(call(`v${n}-1`, "Bash", { command: `cargo test step_${n}`, description: "Run the tests" }))
  // Output comes as it is written: a line may arrive in two pieces.
  for (let i = 0; i < 24; i++) await say({ kind: "tool_output", id: `v${n}-1`, text: `test step_${n}::case_${i}` }, { kind: "tool_output", id: `v${n}-1`, text: " ... ok\n" })
  await say(result(`v${n}-1`, Array.from({ length: 24 }, (_, i) => `test step_${n}::case_${i} ... ok`).join("\n")))
  await say(...tool(`v${n}-2`, "Edit", EDIT, "The file src/rows.rs has been updated."))
  const answer = `Step ${n} is done.\n\n${ANSWER}`
  await say(...pieces(answer).flatMap((said, i): Event[] => (i % 20 ? [{ kind: "text_delta", text: said }] : [{ kind: "text_delta", text: said }, { kind: "usage", output_tokens: i * 2 }])), text(answer))
  if (!mock.down && mock.turn(id) === turn && mock.record(id).busy) mock.play(id, ...ended())
}

/** Keeps the live thread going until the page goes, and answers what is written. */
export function run(mock: MockServer) {
  mock.onTurn = (id, said) => void answerTurn(mock, id, said)
  void (async () => {
    for (let n = 1; ; n++) {
      // A message written there has the turn.
      if (mock.down || mock.record("live").busy) await sleep(500)
      else await liveTurn(mock, "live", n)
      await sleep(6000)
    }
  })()
}

// States that come of writing: `?show=<name>`.

/** The files `@` finds, in every folder. */
const FILES = ["Cargo.toml", "CHANGES.md", "README.md", "a folder/with spaces.md", "src/lib.rs", "src/rows.rs", "src/table.rs", ...Array.from({ length: 80 }, (_, i) => `tests/data/case_${String(i).padStart(2, "0")}.csv`)]

/** The system as the sample windows have it: a folder to pick, and files. */
export function systemOf(mock: MockServer): Native {
  return {
    ...noNative,
    pickFolder: async () => mock.pick(`${HOME}/picked`),
    listFiles: async () => ({ files: FILES, more: false }),
  }
}

/** A picture of 2 by 2 points, which the page draws larger. */
const PICTURE: Picture = { media_type: "image/png", data: "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAFklEQVR4nGP8z8DAwMDAxMDAwMDAAAANHQEDasKb6QAAAABJRU5ErkJggg==" }

/** `said` with a picture and a folded paste after it. */
function withChips(said: string): Draft {
  const picture = pictured(EMPTY, PICTURE)
  const one: Draft = { text: `${said} ${picture.mark} `, chips: [picture] }
  const paste = pasted(one, TESTS)!
  return { text: `${one.text}${paste.mark} `, chips: [picture, paste] }
}

/** Puts `text` in the box: it takes from the state only what was not typed in it. */
const say = (app: App, text: string) => app.composer.put({ text, chips: [] })

/** Writes `text` as the user would, menus and all. */
function write(app: App, text: string) {
  say(app, text)
  app.complete.typed(text, text.length, app.composer.place)
}

export interface Show {
  /** The thread it is in; none: the home screen. */
  thread?: string
  /** What the user does. What waits for an answer that never comes is not waited for. */
  act: (app: App, mock: MockServer) => void | Promise<void>
}

/** Each state of writing, by its name in the address. */
export const SHOWS: Record<string, Show> = {
  commands: { thread: "live", act: (app) => write(app, "/") },
  "command-search": { thread: "live", act: (app) => write(app, "/re") },
  "no-commands": {
    thread: "live",
    act(app, mock) {
      mock.refuse.set("commands.list", { code: "busy", message: "the plugins did not list their commands in time" })
      write(app, "/")
    },
  },
  files: { thread: "live", act: (app) => write(app, "Look at @src") },
  "home-files": { act: (app) => write(app, "Look at @") },
  "chips-draft": { thread: "live", act: (app) => app.composer.put(withChips("The table looks like this:")) },
  "long-draft": { thread: "live", act: (app) => app.composer.put({ text: Array.from({ length: 30 }, (_, i) => `Line ${i + 1} of a long message.`).join("\n"), chips: [] }) },
  "queue-edit": { thread: "queue", act: (app) => app.composer.edit(app.sends.queue()[1]!) },
  "queue-stale": {
    thread: "queue",
    async act(app, mock) {
      await app.composer.edit(app.sends.queue()[0]!)
      say(app, "Then run the whole suite, twice.")
      mock.changeQueue("queue", "q1", { kind: "edit", text: "Another window wrote this." })
      await app.composer.enter()
    },
  },
  sending: {
    thread: "tools",
    async act(app, mock) {
      mock.silent.add("session.send")
      app.composer.put(withChips("On its way:"))
      await app.composer.enter()
      say(app, "And the next one, right behind it.")
      await app.composer.enter()
    },
  },
  taken: {
    thread: "tools",
    async act(app, mock) {
      mock.holdSends = 1
      say(app, "The server has it, Claude does not yet.")
      await app.composer.enter()
    },
  },
  refused: {
    thread: "tools",
    async act(app, mock) {
      mock.refuse.set("session.send", { code: "claude_failed", message: "claude was not found: is it installed?" })
      app.composer.put(withChips("Nothing of this is lost:"))
      await app.composer.enter()
    },
  },
  terminal: {
    thread: "tools",
    async act(app) {
      say(app, "/plugin install tracker")
      await app.composer.enter()
    },
  },
  starting: {
    async act(app, mock) {
      mock.silent.add("session.open")
      say(app, "The first message of a new thread.")
      void app.composer.enter()
    },
  },
  "folder-gone": {
    async act(app, mock) {
      mock.refuse.set("session.open", { code: "bad_request", message: `${PARSER} is not a folder` })
      say(app, "The first message of a new thread.")
      await app.composer.enter()
    },
  },
  "no-folder": {
    act(app) {
      app.native.pickFolder = () => Promise.reject("too many dialogs were declined: try again in a minute")
      return app.folders.pick()
    },
  },
  closed: {
    thread: "tools",
    async act(app, mock) {
      say(app, "This thread closes in another window.")
      mock.closeThread("tools")
    },
  },
}
