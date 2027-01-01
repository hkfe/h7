// Two messages sent while a turn runs wait in the thread's queue (tree 1.3
// Thread.queued) over the composer; Up picks the last one to edit, move,
// send now or withdraw.
import { create, toBinary } from "@bufbuild/protobuf"
import { QueuedMessageSchema } from "@h7/client/pb/h7/svc/tree_pb"

import type { Scene } from "../scene"
import { FIRST_STEP, THREAD } from "../world"

const queued = (id: string, text: string, images = 0) => toBinary(QueuedMessageSchema, create(QueuedMessageSchema, { id, rev: 1n, text, images }))

export default {
  name: "queue",
  size: [100, 30],
  async play(s) {
    s.set(THREAD, "Thread", "title", "Fix the token expiry check")
    s.set(THREAD, "Thread", "status", "running")
    s.set(THREAD, "Thread", "busy", true)
    s.say(...FIRST_STEP)
    s.set(THREAD, "Thread", "queued", [queued("q1", "Then add a test for a token that expires this very second"), queued("q2", "And check the refresh path the same way", 1)])
    await s.until(() => (s.app.session?.queued?.length ?? 0) === 2, "the queue")
    s.advance(8_000)
    await s.snap("waiting")
    s.press({ name: "up" })
    await s.until(() => s.app.queuePick === "q2", "the pick")
  },
} satisfies Scene
