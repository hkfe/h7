// The page: the token from the link `h7 web` printed, the connection to
// the gateway that served this page, and the app shell.

import { render } from "solid-js/web"

import { Connection, takeToken } from "./core/connection"
import { createCore } from "./core/store"
import { App, NoToken } from "./shell/App"

const root = document.getElementById("root")!
const token = takeToken()
if (!token) {
  render(() => <NoToken />, root)
} else {
  const core = createCore(new Connection({ token }))
  render(() => <App core={core} />, root)
  void core.start()
}
