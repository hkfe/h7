// What was said before a fork. The fork's own log starts empty: its first
// entry, thread.created, names the thread it came from and that one's last
// entry then (thread.fork), so what comes before is read from there.

import { fromBinary } from "@bufbuild/protobuf"
import type { RouteCatalog } from "@h7/client"
import { CreatedEventSchema } from "@h7/client/pb/h7/svc/thread_pb"

import type { Event } from "../../model"
import { RouteRows } from "./routes"
import type { Decoders, Ports } from "./types"

/** How many forks of forks are followed back. */
const DEEP = 20

const notice = (text: string, level: "info" | "warn" = "info"): Event => ({ kind: "notice", text, level })

/** The events before those of the thread `created` made; none when it is no fork. It never rejects: what cannot be read is said in their place. */
export async function saidBefore(created: Uint8Array, ports: Ports, decoders: Decoders, catalog: RouteCatalog, deep = 0): Promise<Event[]> {
  const events: Event[] = []
  try {
    const { forkedFrom, fromSeq } = fromBinary(CreatedEventSchema, created)
    if (!forkedFrom || !fromSeq || !ports.entries) return []
    if (deep === DEEP) return [notice("What was said before is in the chats this one was forked from.")]
    const routes = new RouteRows(forkedFrom, catalog)
    for (const entry of await ports.entries(forkedFrom, fromSeq)) {
      if (entry.kind === "thread.created") events.push(...(await saidBefore(entry.payload, ports, decoders, catalog, deep + 1)))
      events.push(...routes.add(entry, decoders.decode(entry)))
    }
  } catch (error) {
    return [notice(`Could not read what was said before the fork: ${(error as Error).message}`, "warn")]
  }
  const settled = new Set(events.flatMap((event) => (event.kind === "approval_resolved" || event.kind === "approval_cancelled" ? [event.request_id] : [])))
  // What still waits in the other thread is not this one's to answer.
  const own = events.filter((event) => !(event.kind === "approval_needed" || event.kind === "question") || settled.has(event.request_id))
  // Nor is the move that waits there: the fork does not make it.
  for (const key of new Set(own.flatMap((event) => (event.kind === "route" && event.tone === "pending" ? [event.key] : [])))) own.push({ kind: "route", key, tone: "pending", text: "", gone: true })
  return [...own, notice("The chat was forked here.")]
}
