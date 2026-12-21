// The `ws` package's Node build. Test runs resolve packages with the
// "browser" condition (vite-plugin-solid sets it so Solid renders in
// jsdom), and ws's browser build is only a stub that throws: so its Node
// entry is loaded by path.

import { createRequire } from "node:module"
import { dirname, join } from "node:path"

import type WebSocketType from "ws"
import type { WebSocketServer as WebSocketServerType } from "ws"

const require = createRequire(import.meta.url)
const ws = require(join(dirname(require.resolve("ws/package.json")), "index.js")) as typeof WebSocketType & {
  WebSocketServer: typeof WebSocketServerType
}

export const WebSocket = ws
export const WebSocketServer = ws.WebSocketServer
