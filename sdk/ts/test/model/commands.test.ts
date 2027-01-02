import { afterEach, expect, test } from "bun:test"

import { create, fromBinary, toBinary } from "@bufbuild/protobuf"
import {
  Address,
  ArgKind,
  Catalog,
  CLIENT_COMMANDS,
  CommandRouter,
  commandName,
  DONE,
  H7Client,
  H7Error,
  IntentHandler,
  IntentKind,
  type IntentSurface,
  newSeed,
  OptionKind,
  Outcome,
  pluginCompleter,
  serviceAddress,
  signerFromSeed,
  ViewKind,
} from "@h7/client"
import { FakeGateway } from "@h7/client/testing"

import { CommandsClient } from "../../src/gen/commands.js"
import { RunReplySchema, RunRequestSchema } from "../../src/gen/pb/h7/svc/commands_pb.js"
import { AskChoiceSchema, CommandReplySchema } from "../../src/gen/pb/h7/svc/intents_pb.js"
import { CompleteReplySchema, CompleteRequestSchema } from "../../src/gen/pb/h7/svc/plugin_pb.js"
import { apply, CATALOG, choiceOption, commandBytes, model, newReplica, optionBytes, provider, selection, set, THREAD } from "../support/catalog"

const NODE = Address.parse("h7://you/laptop")
const ME = NODE.child("client", "tui-1")

const open: H7Client[] = []
afterEach(async () => {
  for (const c of open.splice(0)) await c.close()
})

/** A surface that records each call. */
function recorder() {
  const calls: string[] = []
  const surface: IntentSurface = {
    open: (v) => (calls.push(`open ${v.kind} ${v.option ?? ""}`), DONE),
    focus: () => DONE,
    close: () => DONE,
    ask: (a) => (calls.push(`ask ${a.question}`), Promise.resolve({ cancelled: true as const })),
    reply: (r) => (calls.push(`reply ${r.text}`), DONE),
    notify: () => DONE,
  }
  return { calls, surface }
}

function catalogFixture() {
  const r = newReplica()
  apply(r, [
    set(CATALOG, "Catalog", "commands", [
      commandBytes({ name: "clear", description: "New chat", source: "client" }),
      commandBytes({ name: "help", description: "Keys and commands", source: "builtin" }),
      commandBytes({ name: "mode", description: "Switch the permission mode", source: "builtin", takesArgs: true, argOption: "mode", needsThread: true }),
      commandBytes({ name: "model", description: "Switch the model", source: "builtin", takesArgs: true, argOption: "model", needsThread: true }),
      commandBytes({ name: "backend", description: "Carry on with another agent", source: "builtin", takesArgs: true, argOption: "backend", needsThread: true }),
      commandBytes({ name: "rename", description: "Rename this chat", source: "plugin:chats", takesArgs: true }),
      commandBytes({ name: "review", description: "Review the diff", source: "skill:claude", needsThread: true }),
      commandBytes({ name: "review", description: "Codex review", source: "skill:codex", needsThread: true }),
      commandBytes({ name: "usage:usage", description: "Usage (plugin)", source: "plugin:usage", shadowedBy: "builtin" }),
    ]),
    ...provider("claude", { label: "Claude Code", order: 1 }),
    ...provider("codex", { label: "Codex", order: 2 }),
    ...provider("gemini", { label: "Gemini", order: 3, enabled: false, reason: "not installed" }),
    ...model("claude", "opus", {
      label: "Opus",
      help: "The strongest",
      options: [
        optionBytes({
          id: "mode",
          label: "Mode",
          kind: OptionKind.CHOICE,
          choices: [
            { value: "default", label: "Ask first", help: "" },
            { value: "plan", label: "Plan", help: "Read only" },
            { value: "acceptEdits", label: "Accept edits", help: "" },
          ],
        }),
        choiceOption("effort", ["low", "high"]),
      ],
    }),
    ...model("claude", "sonnet", { label: "Sonnet", order: 1 }),
    ...model("codex", "gpt-6.3", { label: "GPT-6.3" }),
    ...selection("claude", "opus"),
  ])
  return new Catalog(r)
}

async function setup() {
  const gw = await FakeGateway.create(NODE)
  const c = await H7Client.connect({
    endpoint: "mem:",
    client: ME,
    signer: await signerFromSeed(newSeed()),
    dial: gw.dial,
    addressOf: (service) => (service.startsWith("h7://") ? Address.parse(service) : serviceAddress(NODE, service)),
  })
  open.push(c)
  const { calls, surface } = recorder()
  const handler = new IntentHandler(c, surface, { name: "tui" })
  const sent: [string | undefined, string][] = []
  const lines: string[] = []
  gw.handle("commands", "run", (args) => {
    const req = fromBinary(RunRequestSchema, args)
    lines.push(`${req.line} @${req.thread ?? ""} ${req.client?.kind ?? ""}`)
    return reply(req.line)
  })
  let reply: (line: string) => Uint8Array = () => toBinary(RunReplySchema, create(RunReplySchema, { reply: { outcome: Outcome.HANDLED } }))
  const router = new CommandRouter(new CommandsClient(c.transport), {
    send: async (thread, text) => {
      sent.push([thread, text])
      return { seq: 7n }
    },
    intents: handler,
    catalog: catalogFixture(),
    client: { kind: "tui", name: "h7", version: "0.6.0", os: "linux", arch: "x64" },
  })
  return { router, calls, sent, lines, answer: (fn: (line: string) => Uint8Array) => (reply = fn) }
}

const runReply = (r: Parameters<typeof create<typeof RunReplySchema>>[1]) => toBinary(RunReplySchema, create(RunReplySchema, r))

test("a line that is not a command goes to the thread", async () => {
  const { router, sent, lines } = await setup()
  expect(await router.runCommand("hello there", THREAD)).toEqual({ text: "hello there", sent: { seq: 7n } })
  expect(sent).toEqual([[THREAD, "hello there"]])
  expect(lines).toEqual([])
})

test("a client-local command is the window's to do and never reaches the server", async () => {
  const { router, sent, lines } = await setup()
  for (const name of Object.keys(CLIENT_COMMANDS)) expect(await router.runCommand(`/${name}`, THREAD)).toEqual({ local: name as keyof typeof CLIENT_COMMANDS })
  expect(await router.runCommand("  /QUIT  ")).toEqual({ local: "quit" })
  expect([sent, lines]).toEqual([[], []])
})

test("a handled command's intents go to the surface", async () => {
  const { router, calls, lines, answer } = await setup()
  answer(() => runReply({ reply: { outcome: Outcome.HANDLED, intents: [{ id: "i1", kind: IntentKind.OPEN, from: "server", view: { kind: ViewKind.PICKER, option: "mode" } }] } }))
  const out = await router.runCommand("/mode", THREAD)
  expect("reply" in out && out.reply.outcome).toBe(Outcome.HANDLED)
  expect(lines).toEqual([`/mode @${THREAD} tui`])
  expect(calls).toEqual([`open ${ViewKind.PICKER} mode`])
})

test("a pending command's intents go to the surface and its request comes back", async () => {
  const { router, calls, answer } = await setup()
  answer(() => runReply({ reply: { outcome: Outcome.PENDING, request: "q1", intents: [{ id: "i2", kind: IntentKind.ASK, from: "server", ask: { prompt: "p", question: "Let it edit files?" } }] } }))
  const out = await router.runCommand("/mode acceptEdits", THREAD)
  expect("reply" in out && [out.reply.outcome, out.reply.request]).toEqual([Outcome.PENDING, "q1"])
  expect(calls[0]).toBe("ask Let it edit files?")
})

test("send_to_agent sends the reply's message to the thread, else the line", async () => {
  const { router, sent, answer } = await setup()
  answer(() => runReply({ reply: { outcome: Outcome.SEND_TO_AGENT, message: "/review the diff" } }))
  expect(await router.runCommand("/review", THREAD)).toEqual({ text: "/review the diff", sent: { seq: 7n } })
  answer(() => runReply({ reply: { outcome: Outcome.SEND_TO_AGENT } }))
  await router.runCommand("/review now", THREAD)
  expect(sent).toEqual([
    [THREAD, "/review the diff"],
    [THREAD, "/review now"],
  ])
})

test("an older server's reply reads as handled from its text", async () => {
  const { router, calls, answer } = await setup()
  answer(() => runReply({ text: "H7 0.5.3" }))
  const out = await router.runCommand("/version")
  expect("reply" in out && out.reply.outcome).toBe(Outcome.HANDLED)
  expect(calls).toEqual(["reply H7 0.5.3"])
})

test("a line that names no command goes to the thread; other errors are thrown as they are", async () => {
  const { router, sent, answer } = await setup()
  answer(() => {
    throw new H7Error("h7/command_unknown", "/frobnicate is not a built-in command")
  })
  expect(await router.runCommand("/frobnicate now", THREAD)).toEqual({ text: "/frobnicate now", sent: { seq: 7n } })
  expect(sent).toEqual([[THREAD, "/frobnicate now"]])
  answer(() => {
    throw new H7Error("h7/command_usage", "usage: /plugin reload <name>")
  })
  const err = await router.runCommand("/plugin reload", THREAD).catch((e: unknown) => e)
  expect((err as H7Error).code).toBe("h7/command_usage")
  expect(sent).toHaveLength(1)
})

test("commandName reads the name in lower case and the rest", () => {
  expect(commandName("/Model opus high")).toEqual({ name: "model", args: "opus high" })
  expect(commandName("/clear")).toEqual({ name: "clear", args: "" })
  expect(commandName("hello /model")).toBeUndefined()
  expect(commandName("/ spaced")).toBeUndefined()
})

const lineOf = (cs: { line: string }[]) => cs.map((c) => c.line)

test("/mode <TAB> completes from the current model's mode Option, by value or label", async () => {
  const { router } = await setup()
  expect(router.completions("/mode ", THREAD).map((c) => [c.line, c.label, c.detail])).toEqual([
    ["/mode default", "Ask first", ""],
    ["/mode plan", "Plan", "Read only"],
    ["/mode acceptEdits", "Accept edits", ""],
  ])
  expect(lineOf(router.completions("/mode a", THREAD))).toEqual(["/mode default", "/mode acceptEdits"])
  expect(lineOf(router.completions("/mode pl", THREAD))).toEqual(["/mode plan"])
  // No thread: no model, so nothing to complete.
  expect(router.completions("/mode ")).toEqual([])
})

test("/model completes the thread provider's models, /backend the agents that are on", async () => {
  const { router } = await setup()
  expect(router.completions("/model ", THREAD).map((c) => c.value)).toEqual(["opus", "sonnet"])
  expect(router.completions("/backend ", THREAD).map((c) => [c.value, c.label])).toEqual([
    ["claude", "Claude Code"],
    ["codex", "Codex"],
  ])
  // A command with no arg_option completes no argument.
  expect(router.completions("/rename x", THREAD)).toEqual([])
})

test("names complete from the catalog: skills of the thread's provider only, thread commands only in a thread", async () => {
  const { router } = await setup()
  // The client commands this catalog lacks come first.
  expect(lineOf(router.completions("/", THREAD))).toEqual(["/quit", "/resume", "/settings", "/clear", "/help", "/mode ", "/model ", "/backend ", "/rename ", "/review", "/usage:usage"])
  expect(router.completions("/re", THREAD).map((c) => [c.value, c.detail])).toEqual([
    ["resume", CLIENT_COMMANDS.resume.doc],
    ["rename", "Rename this chat"],
    ["review", "Review the diff"],
  ])
  expect(lineOf(router.completions("/"))).toEqual(["/quit", "/resume", "/settings", "/clear", "/help", "/rename ", "/usage:usage"])
})

test("the thread's provider is the agent it runs on, not a selection of another", () => {
  // The selection still names claude (a backend move, or a pick that waits); the thread runs on codex.
  const opts = { send: async () => undefined, intents: { handle: () => create(CommandReplySchema) }, catalog: catalogFixture() }
  const router = new CommandRouter({ run: async () => create(RunReplySchema) }, { ...opts, backend: () => "codex" })
  expect(router.completions("/model ", THREAD).map((c) => c.value)).toEqual(["gpt-6.3"])
  expect(router.completions("/rev", THREAD).map((c) => c.detail)).toEqual(["Codex review"])
  // No backend known: the selection's provider stands in.
  const bare = new CommandRouter({ run: async () => create(RunReplySchema) }, { ...opts, backend: () => "" })
  expect(bare.completions("/model ", THREAD).map((c) => c.value)).toEqual(["opus", "sonnet"])
  expect(bare.completions("/rev", THREAD).map((c) => c.detail)).toEqual(["Review the diff"])
})

test("an older catalog without client commands still completes them", () => {
  const r = newReplica()
  apply(r, [set(CATALOG, "Catalog", "commands", [commandBytes({ name: "help", source: "builtin" })])])
  const router = new CommandRouter({ run: async () => create(RunReplySchema) }, { send: async () => undefined, intents: { handle: () => create(CommandReplySchema) }, catalog: new Catalog(r) })
  expect(lineOf(router.completions("/"))).toEqual(["/clear", "/quit", "/resume", "/settings", "/help"])
})

test("a command written as a dict reads its usage, arg_option and flags", () => {
  const r = newReplica()
  apply(r, [
    set(CATALOG, "Catalog", "commands", [{ name: "effort", description: "Effort", args_hint: "", source: "builtin", usage: "/effort [effort]", needs_thread: true, takes_args: true, arg_option: "effort", shadowed_by: "client" }]),
  ])
  expect(new Catalog(r).commands()[0]).toMatchObject({ usage: "/effort [effort]", needsThread: true, takesArgs: true, argOption: "effort", shadowedBy: "client" })
})

/** A catalog with plugin commands that declare args (plugin API v3 10.1), and a router over it. */
function argsRouter(complete?: Parameters<typeof pluginCompleter>[0]) {
  const r = newReplica()
  apply(r, [
    set(CATALOG, "Catalog", "commands", [
      commandBytes({
        name: "review",
        description: "Review a branch",
        source: "plugin:git",
        aliases: ["rv"],
        category: "git",
        args: [
          { name: "target", kind: ArgKind.CHOICE, required: true, complete: true },
          { name: "into", kind: ArgKind.THREAD },
          { name: "file", kind: ArgKind.PATH },
        ],
      }),
      commandBytes({ name: "git:set", description: "Set one", source: "plugin:git", shadowedBy: "builtin", args: [{ name: "key", kind: ArgKind.OPTION }, { name: "value", kind: ArgKind.CHOICE, complete: true }] }),
      commandBytes({ name: "secret", description: "Not in the menu", source: "plugin:git", hidden: true }),
    ]),
    set(CATALOG, "Catalog", "settings", [optionBytes({ id: "git/remote", label: "Remote", kind: OptionKind.TEXT, source: "plugin:git" })]),
  ])
  const asked: unknown[] = []
  const router = new CommandRouter(
    { run: async () => create(RunReplySchema) },
    {
      send: async () => undefined,
      intents: { handle: () => create(CommandReplySchema) },
      catalog: new Catalog(r),
      threads: () => [
        { id: "h7://you/laptop/thread/t1", label: "Fix the build" },
        { id: "h7://you/laptop/thread/t2", label: "Docs" },
      ],
      paths: (partial) => ["src/main.rs", "src/lib.rs", "README.md"].filter((p) => p.startsWith(partial)),
      ...(complete
        ? { complete: pluginCompleter(complete) }
        : {
            complete: async (plugin, ask) => {
              asked.push({ plugin, ...ask })
              return [create(AskChoiceSchema, { id: "main", label: "main", detail: "the default branch" }), create(AskChoiceSchema, { id: "next", label: "next" })]
            },
          }),
    },
  )
  return { router, asked }
}

test("a hidden command is left out of completion; an alias completes as its command", () => {
  const { router } = argsRouter()
  expect(lineOf(router.completions("/"))).not.toContain("/secret")
  expect(lineOf(router.completions("/sec"))).toEqual([])
  expect(lineOf(router.completions("/r"))).toContain("/review ")
  expect(lineOf(router.completions("/rv"))).toEqual(["/rv "])
  expect(lineOf(router.completions("/rv x h7://you/laptop/thread/t"))).toEqual(["/rv x h7://you/laptop/thread/t1", "/rv x h7://you/laptop/thread/t2"])
})

test("thread, path and option arguments complete in the client", () => {
  const { router } = argsRouter()
  expect(router.completions("/review main ").map((c) => [c.value, c.label])).toEqual([
    ["h7://you/laptop/thread/t1", "Fix the build"],
    ["h7://you/laptop/thread/t2", "Docs"],
  ])
  // Matched by label too.
  expect(lineOf(router.completions("/review main do"))).toEqual(["/review main h7://you/laptop/thread/t2"])
  expect(lineOf(router.completions("/review main t1 src/m"))).toEqual(["/review main t1 src/main.rs"])
  expect(lineOf(router.completions("/git:set "))).toEqual(["/git:set git/remote"])
  // A choice the plugin completes gives nothing without asking it; past the last arg, nothing.
  expect(router.completions("/review ")).toEqual([])
  expect(router.completions("/review a b c d")).toEqual([])
})

test("canComplete says whether the argument typed has anything to complete", () => {
  const { router } = argsRouter()
  expect(router.canComplete("/review ")).toBe(true)
  expect(router.canComplete("/rv main t")).toBe(true)
  expect(router.canComplete("/git:set ")).toBe(true)
  // A name, a command with no args, an unknown command or past the last arg: nothing.
  expect(router.canComplete("/rev")).toBe(false)
  expect(router.canComplete("/secret x")).toBe(false)
  expect(router.canComplete("/nope x")).toBe(false)
  expect(router.canComplete("/review a b c d")).toBe(false)
})

test("a choice the plugin completes asks it, by the name it knows", async () => {
  const { router, asked } = argsRouter()
  expect((await router.complete("/rv ma", "h7://you/laptop/thread/t1")).map((c) => [c.line, c.detail])).toEqual([
    ["/rv main", "the default branch"],
    ["/rv next", ""],
  ])
  await router.complete("/git:set git/remote o")
  expect(asked).toEqual([
    { plugin: "git", name: "review", arg: "target", partial: "ma", thread: "h7://you/laptop/thread/t1" },
    { plugin: "git", name: "set", arg: "value", partial: "o" },
  ])
  // Any other argument completes as completions does.
  expect(lineOf(await router.complete("/review main t2 R"))).toEqual(["/review main t2 README.md"])
})

test("pluginCompleter calls plugin.complete at the plugin's address", async () => {
  const gw = await FakeGateway.create(NODE)
  const c = await H7Client.connect({
    endpoint: "mem:",
    client: ME,
    signer: await signerFromSeed(newSeed()),
    dial: gw.dial,
    addressOf: (service) => (service.startsWith("h7://") ? Address.parse(service) : serviceAddress(NODE, service)),
  })
  open.push(c)
  const got: string[] = []
  gw.handle("git", "complete", (args) => {
    const req = fromBinary(CompleteRequestSchema, args)
    got.push(`${req.name} ${req.arg} ${req.partial}`)
    return toBinary(CompleteReplySchema, create(CompleteReplySchema, { choices: [{ id: "main", label: "main" }] }))
  })
  const { router } = argsRouter(c)
  expect(lineOf(await router.complete("/review m"))).toEqual(["/review main"])
  expect(got).toEqual(["review target m"])
  // A plugin that fails completes nothing.
  gw.handle("git", "complete", () => {
    throw new H7Error("h7/plugin_stopped", "stopped")
  })
  expect(await router.complete("/review m")).toEqual([])
})

test("a command written as a dict reads its args, aliases, category and hidden", () => {
  const r = newReplica()
  apply(r, [
    set(CATALOG, "Catalog", "commands", [
      {
        name: "review",
        description: "Review",
        args_hint: "",
        source: "plugin:git",
        category: "git",
        hidden: true,
        aliases: ["rv", 3],
        args: [{ name: "target", kind: "choice", required: true, complete: true, doc: "A branch" }, { name: "into", kind: "THREAD" }, { name: "odd", kind: "later" }],
      },
    ]),
  ])
  const cmd = new Catalog(r).commands()[0]!
  expect(cmd).toMatchObject({ category: "git", hidden: true, aliases: ["rv"] })
  expect(cmd.args.map((a) => [a.name, a.kind, a.required, a.complete, a.doc])).toEqual([
    ["target", ArgKind.CHOICE, true, true, "A branch"],
    ["into", ArgKind.THREAD, undefined, undefined, ""],
    ["odd", ArgKind.TEXT, undefined, undefined, ""],
  ])
})

