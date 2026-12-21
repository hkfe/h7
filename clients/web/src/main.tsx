// The page: the token from the link `h7 web` printed, the connection to
// the gateway that served this page, and the app shell.

import { render } from "solid-js/web"

import { Connection, forgetToken, takeToken, watchToken } from "./core/connection"
import { createCore } from "./core/store"
import { App, NoToken } from "./shell/App"

const root = document.getElementById("root")!
const token = takeToken()
// A new link pasted into this tab changes only the fragment: start over with it.
watchToken(token, () => location.reload())
if (!token) {
  render(() => <NoToken />, root)
} else {
  const core = createCore(new Connection({ token }))
  // A refused token is not kept for the next reload.
  core.connection.onStatus((status) => {
    if (status === "denied") forgetToken()
  })
  render(() => <App core={core} />, root)
  void core.start()
}
