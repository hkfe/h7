// The service ports: the page's requests as service calls, as the
// TUI makes them (clients/tui/src/connection/sdk/ports.ts, Plan 12 Task 12).
// It runs in the page: no Node modules. A thread is called at its own address (thread.toml); threads,
// commands, backends and the catalog at svc/<name>. The model, mode and
// commands lists are the catalog's, read through the SDK Catalog: a pick
// is catalog.select, a setting catalog.set.

import { fromBinary } from "@bufbuild/protobuf"
import { Address, clearNotice, followEvent, forkThread, type H7Client, pinThread, renameThread, serviceAddress } from "@h7/client"
import { accounts as accountsSvc, backends as backendsSvc, catalog as catalogSvc, commands as commandsSvc, secrets as secretsSvc, threads as threadsSvc, thread as threadSvc, type Transport, usage as usageSvc } from "@h7/client/gen"
import { CreatedEventSchema, SessionStartedEventSchema } from "@h7/client/pb/h7/svc/thread_pb"

import type { Chat, SendResult } from "../../model"
import { CLIENT_VERSION } from "../version"
import { ServerError } from "../errors"
import { storedChatOf } from "../read_only"
import { limitsOf } from "./facts"
import { forAgent } from "./intents"
import { Stored } from "./stored"
import type { LogRecord, Ports } from "./types"

/** How many threads listChats reads, and how many of their first entries at once. */
export const LIST_MAX = 200
export const LIST_PARALLEL = 8

/** ConnectOptions.addressOf for the app: a service named by a full h7:// address goes there. */
export function appAddressOf(node: Address): (service: string) => Address {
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

/** The ports over a connected client; it must have been built with appAddressOf. */
export function servicePorts(client: H7Client): Ports {
  const probe = client.address.nodeAddress().child("thread", "probe").toString()
  let routed: string | undefined
  try {
    routed = client.transport.addressOf(probe).toString()
  } catch {
    // The default addressOf builds svc/<an address>, which is no address.
  }
  if (routed !== probe) {
    throw new ServerError("internal", "the H7 client was connected without addressOf: appAddressOf(node), so thread calls cannot reach a thread", false, undefined, {
      code: "h7/desktop_no_address_of",
    })
  }
  return portsOver(client.transport)
}

export interface ClientInfo {
  name: string
  version: string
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

/** A Windows path: a drive (`C:`) or a share (two backslashes). */
const WINDOWS_PATH = /^(?:[a-zA-Z]:|\\\\)/

/** A whole path without `.`, `..`, doubled or trailing separators; any case and either slash on Windows. */
function normalFolder(path: string): string {
  const windows = WINDOWS_PATH.test(path)
  const sep = windows ? "\\" : "/"
  const parts: string[] = []
  const [head = "", ...rest] = (windows ? path.replaceAll("/", sep) : path).split(sep)
  for (const part of rest) {
    if (part === "" || part === ".") continue
    if (part === "..") parts.pop()
    else parts.push(part)
  }
  const out = [head, ...parts].join(sep) || sep
  return windows ? out.toLowerCase() : out
}

/** A folder as listChats compares it: no trailing separator, no `..`, any case on Windows. */
export function sameFolder(a: string, b: string): boolean {
  return normalFolder(a) === normalFolder(b)
}

function decodeBase64(data: string): Uint8Array {
  return Uint8Array.from(atob(data), (c) => c.charCodeAt(0))
}

/** The system the page runs on, as the browser says it. */
function platformName(): string {
  const said = (globalThis.navigator?.userAgent ?? "").toLowerCase()
  if (said.includes("windows")) return "win32"
  if (said.includes("mac")) return "darwin"
  if (said.includes("linux")) return "linux"
  return ""
}

/** How many of a thread's first entries are read for the id of its chat: it comes with the first message. */
const FIRST_ENTRIES = 12

/** How long the server may take to find a new thread: its index is written after the thread, and waits for the disk. */
const NEW_MS = 10_000

/** @internal The ports over any Transport (servicePorts gives the client's). */
export function portsOver(t: Transport, opts: { clientInfo?: ClientInfo } = {}): Ports {
  const threads = new threadsSvc.ThreadsClient(t)
  const commands = new commandsSvc.CommandsClient(t)
  const backends = new backendsSvc.BackendsClient(t)
  const accounts = new accountsSvc.AccountsClient(t)
  const usage = new usageSvc.UsageClient(t)
  const catalog = new catalogSvc.CatalogClient(t)
  const secrets = new secretsSvc.SecretsClient(t)
  const thread = (address: string) => new threadSvc.ThreadClient(at(t, address))
  const info = opts.clientInfo ?? { name: "desktop", version: CLIENT_VERSION }
  let firstBackend: Promise<string> | undefined

  /** The backend a new thread starts on: the first the server lists, read once. */
  const backendId = (): Promise<string> => {
    firstBackend ??= backends.list({}).then((r) => {
      const id = r.backends[0]?.id
      if (!id) throw new ServerError("unavailable", "no backend is installed")
      return id
    })
    // A failed read is tried again on the next open.
    firstBackend.catch(() => (firstBackend = undefined))
    return firstBackend
  }

  /** The agent's own id of each thread's chat, once read from its log: Claude Code stores that chat too. */
  const agentChats = new Map<string, string>()
  const stored = new Stored(t)

  /** One thread as a Chat from its first entry (thread.created); undefined when it cannot be read. */
  const chatOf = async (address: string, updatedMs: bigint): Promise<Chat | undefined> => {
    let chat: Chat | undefined
    // The import from 0.5 writes the chat's id last. Looked for once: such a log only grows after it.
    const imported = /\/thread\/v05-[^/]*$/.test(address)
    const own = storedChatOf(address)
    if (own !== undefined) agentChats.set(address, own)
    const limit = agentChats.has(address) ? 1 : imported ? 0 : FIRST_ENTRIES
    try {
      for await (const r of threads.transcript({ thread: address, afterSeq: 0n, limit })) {
        const e = r.entry
        if (!chat) {
          if (e?.kind !== "thread.created") return undefined
          const c = fromBinary(CreatedEventSchema, e.payload)
          // A subagent is a thread with a parent, not a chat.
          if (c.parent) return undefined
          chat = { id: address, title: c.title ?? "", cwd: c.cwd, updated_at: Number(updatedMs), pinned: false }
          if (limit === 1) break
        } else if (e?.kind === "thread.session_started") {
          agentChats.set(address, fromBinary(SessionStartedEventSchema, e.payload).sessionId)
          break
        }
      }
    } catch {
      // One unreadable thread does not hide the others.
    }
    return chat
  }

  /** When this window made each thread: `get` may not find it yet. */
  const made = new Map<string, number>()
  const openThread = async (address: string, listed = () => false): Promise<{ thread: string }> => {
    const asked = Date.now()
    let r = await threads.get({ thread: address })
    for (let wait = 20; !r.info && Date.now() - (listed() ? asked : (made.get(address) ?? 0)) < NEW_MS; wait = Math.min(wait * 2, 200)) {
      await new Promise((resolve) => setTimeout(resolve, wait))
      r = await threads.get({ thread: address })
    }
    if (!r.info) throw new ServerError("not_found", `no thread ${address}`)
    return { thread: address }
  }

  const ports: Ports = {
    folder: async (address) => (await chatOf(address, 0n))?.cwd,
    listChats: async (cwd, scope) => {
      // limit 0 (the server default), not LIST_MAX: subagent threads are in
      // the list too, and they must not push chats out of the first LIST_MAX.
      const list = (await threads.list({ limit: 0 })).threads.filter((i) => isTopThread(i.address)).slice(0, LIST_MAX)
      const own = await pool(list, LIST_PARALLEL, (i) => chatOf(i.address, i.updatedMs))
      const chats = [...own, ...(await stored.list(new Set(agentChats.values())))]
      return chats.filter((c): c is Chat => c !== undefined && (scope === "all" || sameFolder(c.cwd, cwd)))
    },
    open: async (req) => {
      if (req.thread) return openThread(req.thread, req.listed)
      if (req.chatId) {
        if (req.chatId.startsWith("h7://") && Address.tryParse(req.chatId)) return openThread(req.chatId, req.listed)
        throw new ServerError("not_found", `no thread ${req.chatId}`)
      }
      const r = await threads.create({ cwd: req.cwd, backend: await backendId() })
      made.set(r.thread, Date.now())
      return { thread: r.thread }
    },
    stored,
    // SdkServer stops following the log; the server keeps no attach count.
    detach: async () => {},
    close: async (address) => {
      await thread(address).close({})
    },
    rename: (address, title) => renameThread(t, address, title),
    pin: (address, pinned) => pinThread(t, address, pinned),
    fork: async (address, title) => {
      const fork = await forkThread(t, address, title ? { title } : {})
      made.set(fork, Date.now())
      return fork
    },
    entries: async (address, last) => {
      const records: LogRecord[] = []
      let at: { seq: bigint; hash?: Uint8Array } = { seq: 0n }
      // A page ends where the server says; one with nothing in it was the last.
      for (let more = true; more; ) {
        more = false
        for await (const { entry } of threads.transcript({ thread: address, afterSeq: at.seq, limit: 0, ...(at.hash ? { afterHash: at.hash } : {}) })) {
          if (!entry || entry.seq > last) return records
          records.push({ thread: address, seq: entry.seq, kind: entry.kind, actor: entry.actor, timeMs: entry.timeMs, payload: entry.payload })
          at = { seq: entry.seq, hash: entry.hash }
          more = entry.seq < last
        }
      }
      return records
    },
    send: async (req): Promise<Partial<SendResult> & { item?: string }> => {
      const th = thread(req.thread)
      let item: string | undefined
      // thread.steer has no images: a steer with images is sent as a normal
      // (queued) message, so the images are not lost.
      if (req.steer && req.attachments.length === 0) await th.steer({ text: req.text })
      // The server reads the media type from the bytes.
      else ({ queued: item } = await th.send({ text: req.text, images: req.attachments.map((a) => decodeBase64(a.data)) }))
      // thread.send has no send_id, so the server does not dedupe a retry.
      return req.sendId ? { send_id: req.sendId, state: "accepted", ...(item ? { item } : {}) } : {}
    },
    chipRemove: async (address, chip) => {
      await thread(address).removeContext({ id: String(chip) })
    },
    clearNotice: (address) => clearNotice(t, address),
    approve: async (req) => {
      // No scope: a rule is kept by answering the ask's prompt (./rules.ts).
      await thread(req.thread).approve({
        requestId: req.requestId,
        decision: req.decision === "always" ? "allow" : req.decision,
        ...(req.input === undefined ? {} : { editedJson: JSON.stringify(req.input) }),
        ...(req.reason ? { reason: req.reason } : {}),
      })
    },
    // The server keeps no such thing.
    seen: async () => {},
    answer: async (address, requestId, answers) => {
      await thread(address).answerQuestion({ requestId, answers })
    },
    interrupt: async (address) => {
      await thread(address).interrupt({})
    },
    // Each names the rev this window saw.
    queue: async (address, item, rev, op) => {
      const th = thread(address)
      const at = { id: item, rev: BigInt(rev) }
      if (op.kind === "edit") await th.queueEdit({ ...at, text: op.text })
      else if (op.kind === "withdraw") await th.queueWithdraw(at)
      else if (op.kind === "move") await th.queueMove({ ...at, to: op.to })
      else await th.queueSendNow(at)
      return {}
    },
    select: async (req) => {
      await catalog.select(req)
    },
    swapBackend: async (address, backend) => {
      const { swapped } = await thread(address).swapBackend({ backend })
      if (!swapped) throw new ServerError("unavailable", "the agent was not changed")
    },
    accounts: async () => (await accounts.list({})).accounts.map(({ id, backend, name, state, billing, isDefault, removed }) => ({ id, backend, name, state, billing, isDefault, removed })),
    checkAccounts: async (backend) => void (await accounts.check({ backend })),
    onAccounts: (fn) => followEvent(t, "accounts", "changed", fn, fn),
    planLimits: async () => new Map((await usage.limits({})).limits.map((l) => [l.backend, limitsOf(l)])),
    onPlanLimits: (fn) => followEvent(t, "usage", "limits_changed", fn, fn),
    useAccount: async (req) => {
      const { moved, needsOk, pending } = await thread(req.thread).useAccount({ account: req.account, accepted: [...req.accepted] })
      return { moved, needsOk, pending }
    },
    set: async (id, value) => {
      await catalog.set({ id, value })
    },
    setSecret: async (plugin, key, value) => {
      await secrets.setPlugin({ plugin, key, value })
    },
    runCommand: async (req) => {
      try {
        const { text, reply } = await commands.run({
          line: `/${req.name}${req.args ? ` ${req.args}` : ""}`,
          ...(req.thread ? { thread: req.thread } : {}),
          client: { kind: "desktop", name: info.name, version: info.version, os: platformName(), arch: "" },
        })
        // Not a command of the server's after all.
        if (reply && forAgent(reply)) return { handled: false, ...(reply.message ? { send: reply.message } : {}) }
        return { handled: true, ...(text ? { text } : {}), ...(reply ? { reply } : {}) }
      } catch (e) {
        // Neither a built-in nor a plugin's: the App sends the line to the thread.
        if (codeOf(e) === "h7/command_unknown") return { handled: false }
        throw e
      }
    },
    stop: async (ifIdle = false) => {
      await commands.stop({ ifIdle })
    },
    // No thread.delta remote: text arrives as finished thread.text blocks.
    onDelta: () => () => {},
  }
  return ports
}
