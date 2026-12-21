// `bun run dev:mock`: the TUI against the mock server, in a temporary H7 home.

import { mkdtempSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { serverAddress } from "../../../protocol/ts/address"
import { MockServer, type Script } from "./server"

const file = process.argv[2] ?? join(import.meta.dir, "sessions", "demo.json")
const script = (await Bun.file(file).json()) as Script
const home = mkdtempSync(join(tmpdir(), "h7-mock-"))
process.env.H7_HOME = home
const server = new MockServer(script, { stepDelay: 60 })
await server.listen(serverAddress(home))
await import("../src/main")
