// The service ports: the TUI's requests as H7 0.6.0 service calls (Plan 12
// Task 12). A thread is called at its own address (thread.toml); threads,
// commands, backends and the catalog at svc/<name>. The model, mode and
// commands lists are the catalog's, read through the SDK Catalog: a pick
// is catalog.select, a setting catalog.set. Requests with no 0.6 service
// say so with UNBOUND, so nothing pretends to work.

import { posix, win32 } from "node:path"

import { fromBinary } from "@bufbuild/protobuf"
import { Address, clearNotice, followEvent, forkThread, type H7Client, H7Error, pinThread, renameThread, serviceAddress } from "@h7/client"
import { accounts as accountsSvc, backends as backendsSvc, catalog as catalogSvc, commands as commandsSvc, plugins as pluginsSvc, secrets as secretsSvc, threads as threadsSvc, thread as threadSvc, type Transport, usage as usageSvc } from "@h7/client/gen"
import * as commandsPb from "@h7/client/pb/h7/svc/commands_pb"
import * as intentsPb from "@h7/client/pb/h7/svc/intents_pb"
import { CreatedEventSchema } from "@h7/client/pb/h7/svc/thread_pb"

import type { Chat, SendResult } from "../../model"
import { CLIENT_VERSION } from "../../version"
import { type BackendState, ServerError } from "../port"
import type { Ports } from "./types"

/** The ServerError details code of a port that is not bound yet. */
export const UNBOUND = "h7/tui_unbound"

/** How many threads listChats reads, and how many of their first entries at once. */
export const LIST_MAX = 200
export const LIST_PARALLEL = 8

/** ConnectOptions.addressOf for the TUI: a service named by a full h7:// address goes there. */
export function tuiAddressOf(node: Address): (service: string) => Address {
  return (service) => (service.startsWith("h7://") ? Address.parse(service) : serviceAddress(node, service))
}

/** A Transport that sends every service call to one address (a thread). */
function at(t: Transport, address: string): Transport {
  return {
    call: (_s, method, req) => t.call(address, method, req),
    stream: (_s, method, req) => t.stream(address, method, req),
    subscribe: (_s, event, fn) => t.subscribe(address, event, fn),
    fire: (_s, remote, payload, unreliable) => t.fire(address, remote, payload, unreliable),
    invoke: (_s, remote, payload) => t.invoke(address, remote, payload),
    listen: (_s, remote, fn) => t.listen(address, remote, fn),
  }
}

/** The ports over a connected client; it must have been built with tuiAddressOf. */
export function servicePorts(client: H7Client): Ports {
  const probe = client.address.nodeAddress().child("thread", "probe").toString()
  let routed: string | undefined
  try {
    routed = client.transport.addressOf(probe).toString()
  } catch {
    // The default addressOf builds svc/<an address>, which is no address.
  }
  if (routed !== probe) {
    throw new ServerError("internal", "the H7 client was connected without addressOf: tuiAddressOf(node), so thread calls cannot reach a thread", false, undefined, {
      code: "h7/tui_no_address_of",
    })
  }
  return portsOver(client.transport)
}

export interface ClientInfo {
  name: string
  version: string
}

/** commands.Action as the window acts on it (0 and unknown values show the text). */
function commandAction(action: commandsPb.Action): "show" | "quit" | "help" {
  if (action === commandsPb.Action.QUIT) return "quit"
  if (action === commandsPb.Action.HELP) return "help"
  return "show"
}

function unbound(what: string): () => Promise<never> {
  return async () => {
    throw new ServerError("unavailable", `${what} is not in H7 0.6.0`, false, undefined, { code: UNBOUND })
  }
}

const codeOf = (e: unknown) => (e as { code?: unknown } | null)?.code

/** Runs fn over items, at most `n` at once, keeping their order. */
async function pool<T, R>(items: readonly T[], n: number, fn: (item: T) => Promise<R>): Promise<R[]> {
  const out: R[] = new Array(items.length)
  let next = 0
  const worker = async () => {
    while (next < items.length) {
      const i = next++
      out[i] = await fn(items[i] as T)
    }
  }
  await Promise.all(Array.from({ length: Math.min(n, items.length) }, worker))
  return out
}

/** A top-level thread: <node>/thread/<id>. A subagent's thread sits below its parent's (spec 4, 7). */
export function isTopThread(address: string): boolean {
  const a = Address.tryParse(address)
  return a !== undefined && a.kind === "thread" && a.parent()?.isNode() === true
}

/** A folder as listChats compares it: resolved (no trailing separator, no ..), any case on Windows. */
export function sameFolder(a: string, b: string, platform: NodeJS.Platform = process.platform): boolean {
  const norm = platform === "win32" ? (p: string) => win32.resolve(p).toLowerCase() : (p: string) => posix.resolve(p)
  return norm(a) === norm(b)
}

function decodeBase64(data: string): Uint8Array {
  return Uint8Array.from(Buffer.from(data, "base64"))
}

/** @internal The ports over any Transport (servicePorts gives the client's). */
export function portsOver(t: Transport, opts: { clientInfo?: ClientInfo } = {}): Ports {
  const threads = new threadsSvc.ThreadsClient(t)
  const commands = new commandsSvc.CommandsClient(t)
  const backends = new backendsSvc.BackendsClient(t)
  const catalog = new catalogSvc.CatalogClient(t)
  const secrets = new secretsSvc.SecretsClient(t)
  const usage = new usageSvc.UsageClient(t)
  const accounts = new accountsSvc.AccountsClient(t)
  const plugins = new pluginsSvc.PluginsClient(t)
  const thread = (address: string) => new threadSvc.ThreadClient(at(t, address))
  const info = opts.clientInfo ?? { name: "tui", version: CLIENT_VERSION }
  let listed: Promise<BackendState[]> | undefined

  /** The backends the server lists, whether each is on, read once. */
  const backendStates = (): Promise<BackendState[]> => {
    listed ??= backends.list({}).then((r) =>
      r.backends.map((b) => ({
        id: b.id,
        name: b.name,
        ...(b.enabled === undefined ? {} : { enabled: b.enabled }),
        ...(b.experimental === undefined ? {} : { experimental: b.experimental }),
        ...(b.why ? { why: b.why } : {}),
      })),
    )
    // A failed read is tried again on the next call.
    listed.catch(() => (listed = undefined))
    return listed
  }

  /** The backend a new thread starts on: the first the server lists that is on (unset is on). */
  const backendId = async (): Promise<string> => {
    const all = await backendStates()
    const id = all.find((b) => b.enabled !== false)?.id
    if (!id) throw new ServerError("unavailable", all.length > 0 ? "no backend is on" : "no backend is installed")
    return id
  }

  /** One thread as a Chat from its first entry (thread.created); undefined when it cannot be read. */
  const chatOf = async (address: string, updatedMs: bigint): Promise<Chat | undefined> => {
    try {
      for await (const r of threads.transcript({ thread: address, afterSeq: 0n, limit: 1 })) {
        const e = r.entry
        if (e?.kind !== "thread.created") return undefined
        const c = fromBinary(CreatedEventSchema, e.payload)
        // A subagent is a thread with a parent, not a chat.
        if (c.parent) return undefined
        return { id: address, title: c.title ?? "", cwd: c.cwd, updated_at: Number(updatedMs), pinned: false }
      }
    } catch {
      // One unreadable thread does not hide the others.
    }
    return undefined
  }

  const openThread = async (address: string): Promise<{ thread: string }> => {
    const r = await threads.get({ thread: address })
    if (!r.info) throw new ServerError("not_found", `no thread ${address}`)
    return { thread: address }
  }

  const ports: Ports = {
    listChats: async (cwd, scope) => {
      // limit 0 (the server default), not LIST_MAX: subagent threads are in
      // the list too, and they must not push chats out of the first LIST_MAX.
      const list = (await threads.list({ limit: 0 })).threads.filter((i) => isTopThread(i.address)).slice(0, LIST_MAX)
      const chats = await pool(list, LIST_PARALLEL, (i) => chatOf(i.address, i.updatedMs))
      return chats.filter((c): c is Chat => c !== undefined && (scope === "all" || sameFolder(c.cwd, cwd)))
    },
    backends: backendStates,
    open: async (req) => {
      if (req.thread) return openThread(req.thread)
      if (req.chatId) {
        if (req.chatId.startsWith("h7://") && Address.tryParse(req.chatId)) return openThread(req.chatId)
        throw new ServerError("not_found", `no thread ${req.chatId} (0.5 chats arrive by the 0.5 import)`)
      }
      // env has no 0.6 field: a thread's environment is its workspace's.
      const r = await threads.create({ cwd: req.cwd, backend: req.backend ?? (await backendId()), ...(req.title ? { title: req.title } : {}) })
      return { thread: r.thread }
    },
    // SdkServer stops following the log; 0.6 keeps no attach count.
    detach: async () => {},
    close: async (address) => {
      await thread(address).close({})
    },
    send: async (req): Promise<SendResult | Record<string, never>> => {
      const th = thread(req.thread)
      // thread.steer has no images: a steer with images is sent as a normal
      // (queued) message, so the images are not lost.
      if (req.steer && req.attachments.length === 0) await th.steer({ text: req.text })
      // media_type has no 0.6 field: the server reads the bytes.
      else await th.send({ text: req.text, images: req.attachments.map((a) => decodeBase64(a.data)) })
      // 0.6 thread.send has no send_id, so the server does not dedupe a retry.
      return req.sendId ? { send_id: req.sendId, state: "accepted", duplicate: false } : {}
    },
    chipRemove: async (address, chip) => {
      await thread(address).removeContext({ id: String(chip) })
    },
    approve: async (req) => {
      // 0.6 has no "don't ask again" scope: `mode` switches the session's
      // permission mode, so the App's scope is not sent, and "always" is a
      // plain allow.
      await thread(req.thread).approve({
        requestId: req.requestId,
        decision: req.decision === "always" ? "allow" : req.decision,
        ...(req.input === undefined ? {} : { editedJson: JSON.stringify(req.input) }),
        ...(req.reason ? { reason: req.reason } : {}),
      })
    },
    // No 0.6 concept; SdkServer still sends it, so it must not fail.
    seen: async () => {},
    answer: async (address, requestId, answers) => {
      await thread(address).answerQuestion({ requestId, answers })
    },
    interrupt: async (address) => {
      await thread(address).interrupt({})
    },
    // thread.queue_*: each names the rev this window saw. A whole message
    // is in the tree (Thread.queued), so SdkServer answers `get` itself.
    queue: async (address, item, rev, op) => {
      const th = thread(address)
      const at = { id: item, rev: BigInt(rev) }
      if (op.kind === "edit") await th.queueEdit({ ...at, text: op.text })
      else if (op.kind === "withdraw") await th.queueWithdraw(at)
      else if (op.kind === "move") await th.queueMove({ ...at, to: op.to })
      else if (op.kind === "send_now") await th.queueSendNow(at)
      else throw new ServerError("bad_request", "a queued message is read from the thread's node, not called for")
      return {}
    },
    control: async (address, what, value) => {
      const th = thread(address)
      if (what === "model") await th.setModel({ model: value })
      else if (what === "effort") await th.setEffort({ effort: value })
      else await th.setMode({ mode: value })
    },
    swapBackend: async (address, backend) => (await thread(address).swapBackend({ backend })).swapped,
    select: async (req) => {
      await catalog.select(req)
    },
    set: async (id, value) => {
      await catalog.set({ id, value })
    },
    setSecret: async (plugin, key, value) => {
      await secrets.setPlugin({ plugin, key, value })
    },
    rename: (address, title) => renameThread(t, address, title),
    pin: (address, pinned) => pinThread(t, address, pinned),
    fork: (address, title) => forkThread(t, address, title ? { title } : {}),
    clearNotice: (address) => clearNotice(t, address),
    runCommand: async (req) => {
      try {
        const ran = await commands.run({
          line: `/${req.name}${req.args ? ` ${req.args}` : ""}`,
          ...(req.thread ? { thread: req.thread } : {}),
          client: { kind: "tui", name: info.name, version: info.version, os: process.platform, arch: process.arch },
        })
        // An agent skill or plain text: the App sends the line to the thread.
        if (ran.reply?.outcome === intentsPb.Outcome.SEND_TO_AGENT) return { handled: false }
        return { handled: true, text: ran.text, action: commandAction(ran.action), ...(ran.reply ? { reply: ran.reply } : {}) }
      } catch (e) {
        // Not a built-in: the App sends the line to the thread.
        if (codeOf(e) === "h7/command_unknown") return { handled: false }
        throw e
      }
    },
    pluginLog: async (name) => (await plugins.log({ name })).lines.map((l) => (l.level ? `${l.level} ${l.text}` : l.text)),
    // Needs server:stop, which only the local owner's window has (LOCAL_TOOLS).
    stop: async (ifIdle = false) => {
      await commands.stop({ ifIdle })
    },
    // h7 update: every window's status line says the version is ready. Needs server:stop too.
    updateReady: async (version) => {
      await commands.updateReady({ version })
    },
    // A plugin does not describe UI in 0.6 (spec 9.3).
    viewEvent: unbound("plugin views"),
    // No thread.delta remote: text arrives as finished thread.text blocks.
    onDelta: () => () => {},
    planLimits: async (backend) => {
      const l = (await usage.limits({})).limits.find((x) => x.backend === backend)
      if (!l) return undefined
      return {
        kind: "limits",
        ...(l.session === undefined ? {} : { session: l.session }),
        ...(l.weekly === undefined ? {} : { weekly: l.weekly }),
        ...(l.resetsAtMs === undefined ? {} : { resets_at_ms: Number(l.resetsAtMs) }),
        limited: l.limited,
        ...(l.paidExtra ? { paid_extra: true } : {}),
      }
    },
    onPlanLimits: (fn) => followEvent(t, "usage", "limits_changed", fn, fn),
    accounts: async () => {
      const [list, known] = await Promise.all([accounts.list({}), backends.list({}).catch(() => undefined)])
      const names = new Map(known?.backends.map((b) => [b.id, b.name]))
      return list.accounts.map(({ id, backend, name, state, billing, isDefault, removed }) => {
        const provider = names.get(backend)
        return { id, backend, name, state, billing, isDefault, removed, ...(provider ? { provider } : {}) }
      })
    },
    checkAccounts: async (backend) => void (await accounts.check({ backend })),
    onAccounts: (fn) => followEvent(t, "accounts", "changed", fn, fn),
    useAccount: async (req) => {
      const r = await thread(req.thread)
        .useAccount({ account: req.account, accepted: [...req.accepted] })
        .catch((e) => {
          // The Warden speaks of a grant; the user needs to know who can give it.
          if (codeOf(e) !== "h7/tool_not_granted") throw e
          throw new H7Error("h7/tool_not_granted", "This device may not change accounts.", { next: "the owner can pair it again with --tools '*,accounts:use'" })
        })
      return { moved: r.moved, needsOk: r.needsOk }
    },
  }
  return ports
}
