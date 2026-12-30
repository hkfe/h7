// `npm run dev:mock` with `?sdk`: the page on H7 0.6, through the adapter
// (src/connection/sdk/server.ts) over the SDK's FakeGateway, as the tests
// of test/sdk_fakes.ts. The threads are the scenes' (./scenes.ts): each is
// a Thread node, and its log the scene's events, as the test decoders read
// them. What is written is answered with a few words. The rest of the
// scenes (plugins' views, cards that come, stored chats) is the mock's
// until it moves here too.

import type { FakeGateway } from "@h7/client/testing"

import type { ServerLink } from "../src/connection/link"
import { SdkServer } from "../src/connection/sdk/server"
import type { Ports } from "../src/connection/sdk/types"
import type { Event } from "../src/protocol"
import type { MockServer } from "../test/mock"
import { fillPlugins } from "./plugin_demo"
import { decoders, fakeClient, fakePorts, say, sdkGateway } from "../test/sdk_fakes"

/** The FakeGateway with the threads of `mock`, the link to it, and each thread's address by its id in the scenes; with `plugins`, one that shows something everywhere. */
export async function sdkLink(mock: MockServer, plugins?: { thread: string | null }): Promise<{ gw: FakeGateway; link: ServerLink; ids: Map<string, string> }> {
  const records = mock.ids().map((id) => mock.record(id))
  const { gw, threads } = await sdkGateway(
    records.map((r) => ({ title: r.name ?? r.title, status: r.waiting ? "waiting" : r.busy ? "running" : "idle", updated_ms: r.since_ms ?? 0 })),
  )
  const ids = new Map(records.map((r, i) => [r.session_id, threads[i]!]))
  for (const [id, thread] of ids) for (const event of mock.log(id)) say(gw, event, thread)
  const ports: Ports = fakePorts([])
  ports.send = async (req) => {
    const answer: Event[] = [{ kind: "user", text: req.text } as Event, { kind: "text", text: `You wrote: ${req.text}` } as Event]
    for (const event of answer) say(gw, event, req.thread)
    return {}
  }
  ports.rename = async (thread, title) => gw.set(thread, "Thread", "title", title, thread)
  ports.pin = async (thread, pinned) => gw.set(thread, "Thread", "pinned", pinned, thread)
  if (plugins) fillPlugins(gw, ids.get(plugins.thread ?? ""))
  return { gw, link: new SdkServer(await fakeClient(gw), ports, decoders), ids }
}
