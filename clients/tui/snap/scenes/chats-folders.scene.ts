// ctrl+r: the chats grouped by folder, the window's folder first with
// `(here)`, a heading per folder.
import { ctrl } from "../../src/input/key"
import type { Scene } from "../scene"
import { CHATS, HOME, NODE } from "../world"

export default {
  name: "chats-folders",
  size: [100, 24],
  // Two chats in another folder, between this folder's.
  chats: [
    CHATS[0]!,
    { id: `${NODE}/thread/7`, title: "Why do billing webhooks retry?", cwd: `${HOME}/work/billing`, updated_at: CHATS[0]!.updated_at - 60_000, pinned: false },
    ...CHATS.slice(1),
    { id: `${NODE}/thread/8`, title: "Bump the Stripe SDK", cwd: `${HOME}/work/billing`, updated_at: CHATS[3]!.updated_at - 60_000, pinned: false },
  ],
  async play(s) {
    s.press(ctrl("r"))
    await s.until(() => s.app.picker?.kind === "chats", "the chats")
  },
} satisfies Scene
