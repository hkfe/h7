// The `/` menu: the window's own commands the catalog does not list yet,
// then the catalog's in its order (the server's built-ins and the
// plugins' commands).
import { create, toBinary } from "@bufbuild/protobuf"
import { CommandSchema } from "@h7/client/pb/h7/svc/catalog_pb"

import type { Scene } from "../scene"
import { NODE, THREAD } from "../world"

const row = (name: string, description: string, source: string) => toBinary(CommandSchema, create(CommandSchema, { name, description, source }))

export default {
  name: "commands-menu",
  size: [100, 18],
  async play(s) {
    s.set(THREAD, "Thread", "title", "Fix the token expiry check")
    s.set(`${NODE}/catalog/main`, "Catalog", "commands", [
      row("model", "Switch the model: /model [model] [effort]", "builtin"),
      row("effort", "Set how hard the model thinks", "builtin"),
      row("mode", "Switch the permission mode", "builtin"),
      row("backend", "Move this thread to another coding agent", "builtin"),
      row("rename", "Rename this thread", "plugin:chats"),
      row("fork", "Fork this thread", "plugin:fork"),
    ])
    s.type("/")
    await s.until(() => (s.app.menu()?.length ?? 0) >= 9, "the menu")
  },
} satisfies Scene
