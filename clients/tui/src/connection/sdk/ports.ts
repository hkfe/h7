// The service ports: the TUI's requests as H7 0.6.0 service calls (Plan 12
// Task 12). A thread is called at its own address (thread.toml); threads,
// commands and backends at svc/<name>. Requests with no 0.6 service say so
// with UNBOUND, so nothing pretends to work.

import { fromBinary } from "@bufbuild/protobuf"
import { Address, type H7Client, serviceAddress } from "@h7/sdk"
import { backends as backendsSvc, commands as commandsSvc, threads as threadsSvc, thread as threadSvc, type Transport } from "@h7/sdk/gen"
import { CreatedEventSchema } from "@h7/sdk/pb/h7/svc/thread_pb"

import type { BackendEntry, Chat, Command, SendResult } from "../../protocol"
import { CLIENT_VERSION } from "../client"
import { ServerError } from "../port"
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

function decodeBase64(data: string): Uint8Array {
  return Uint8Array.from(Buffer.from(data, "base64"))
}

/** @internal The ports over any Transport (servicePorts gives the client's). */
export function portsOver(t: Transport, opts: { clientInfo?: ClientInfo } = {}): Ports {
  const threads = new threadsSvc.ThreadsClient(t)
  const commands = new commandsSvc.CommandsClient(t)
  const backends = new backendsSvc.BackendsClient(t)
  const thread = (address: string) => new threadSvc.ThreadClient(at(t, address))
  const info = opts.clientInfo ?? { name: "tui", version: CLIENT_VERSION }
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

  /** One thread as a Chat from its first entry (thread.created); undefined when it cannot be read. */
  const chatOf = async (address: string, updatedMs: bigint): Promise<Chat | undefined> => {
    try {
      for await (const r of threads.transcript({ thread: address, afterSeq: 0n, limit: 1 })) {
        const e = r.entry
        if (e?.kind !== "thread.created") return undefined
        const c = fromBinary(CreatedEventSchema, e.payload)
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
      const list = (await threads.list({ limit: 0 })).threads.slice(0, LIST_MAX)
      const chats = await pool(list, LIST_PARALLEL, (i) => chatOf(i.address, i.updatedMs))
      return chats.filter((c): c is Chat => c !== undefined && (scope === "all" || c.cwd === cwd))
    },
    open: async (req) => {
      if (req.thread) return openThread(req.thread)
      if (req.chatId) {
        if (req.chatId.startsWith("h7://") && Address.tryParse(req.chatId)) return openThread(req.chatId)
        throw new ServerError("not_found", `no thread ${req.chatId} (0.5 chats arrive by the 0.5 import)`)
      }
      // env has no 0.6 field: a thread's environment is its workspace's.
      const r = await threads.create({ cwd: req.cwd, backend: await backendId() })
      return { thread: r.thread }
    },
    // SdkServer stops following the log; 0.6 keeps no attach count.
    detach: async () => {},
    close: async (address) => {
      await thread(address).close({})
    },
    send: async (req): Promise<SendResult | Record<string, never>> => {
      const th = thread(req.thread)
      if (req.steer) await th.steer({ text: req.text })
      // media_type has no 0.6 field: the server reads the bytes.
      else await th.send({ text: req.text, images: req.attachments.map((a) => decodeBase64(a.data)) })
      return req.sendId ? { send_id: req.sendId, state: "accepted", duplicate: false } : {}
    },
    chipRemove: async (address, chip) => {
      await thread(address).removeContext({ id: String(chip) })
    },
    approve: async (req) => {
      await thread(req.thread).approve({
        requestId: req.requestId,
        decision: req.decision,
        ...(req.input === undefined ? {} : { editedJson: JSON.stringify(req.input) }),
        ...(req.reason ? { reason: req.reason } : {}),
        ...(req.scope ? { mode: req.scope } : {}),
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
    // 0.6 queues sends on the server and has no edit or move.
    queue: unbound("editing the send queue"),
    setModel: async (address, model) => {
      await thread(address).setModel({ model })
    },
    setMode: async (address, mode) => {
      await thread(address).setMode({ mode })
    },
    commands: async (): Promise<Command[]> =>
      (await commands.list({})).commands.map((c) => ({ name: c.name, description: c.summary, source: "h7", runs: true, detail: c.usage })),
    runCommand: async (req) => {
      try {
        await commands.run({
          line: `/${req.name}${req.args ? ` ${req.args}` : ""}`,
          ...(req.thread ? { thread: req.thread } : {}),
          client: { kind: "tui", name: info.name, version: info.version, os: process.platform, arch: process.arch },
        })
        return { handled: true }
      } catch (e) {
        // Not a built-in: the App sends the line to the thread.
        if (codeOf(e) === "h7/command_unknown") return { handled: false }
        throw e
      }
    },
    backends: async (): Promise<BackendEntry[]> => (await backends.list({})).backends.map((b) => ({ id: b.id, name: b.name, enabled: true, experimental: false })),
    // No 0.6 service stops the node yet.
    stop: unbound("stopping the server"),
    // A plugin does not describe UI in 0.6 (spec 9.3).
    viewEvent: unbound("plugin views"),
    // No thread.delta remote: text arrives as finished thread.text blocks.
    onDelta: () => () => {},
  }
  return ports
}
