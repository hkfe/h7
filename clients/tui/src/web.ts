// `h7 web`: the web client's gateway, loaded at run time. It is built apart
// (clients/web, `npm run build`: dist/gateway.js beside dist/app/) and
// shipped as web/ beside h7; this file does not import clients/web (T1).
// See docs/design/web-client.md.

import { existsSync } from "node:fs"
import { dirname, join } from "node:path"
import { pathToFileURL } from "node:url"

import { CLIENT_VERSION } from "./connection/client"

/**
 * The checkout's build, clients/web/dist/gateway.js, when running from the
 * sources. Not in the compiled `h7`: its own folder is Bun's embedded one.
 */
export function checkoutGateway(dir = import.meta.dir): string | undefined {
  if (dir.startsWith("/$bunfs") || /^[A-Za-z]:[\\/]~BUN[\\/]/.test(dir)) return undefined
  return join(dir, "..", "..", "web", "dist", "gateway.js")
}

/** `H7_WEB`, else `web/gateway.js` beside this executable, else (from the sources) clients/web/dist/gateway.js. */
export function gatewayPath(env: NodeJS.ProcessEnv = process.env, exe = process.execPath, dir = import.meta.dir): string | undefined {
  if (env.H7_WEB) return env.H7_WEB
  const options = [join(dirname(exe), "web", "gateway.js"), checkoutGateway(dir)]
  return options.find((path) => path !== undefined && existsSync(path))
}

interface GatewayModule {
  main(argv: string[], context?: { version?: string }): Promise<number>
}

/** Runs `h7 web ...`; the exit code once it stops. */
export async function runWeb(argv: string[], env: NodeJS.ProcessEnv = process.env, exe = process.execPath): Promise<number> {
  const path = gatewayPath(env, exe)
  if (!path) {
    process.stderr.write(
      "h7 web: the web client is not installed (no web/gateway.js beside h7). " +
        "From a checkout, build it: cd clients/web && npm ci && npm run build\n",
    )
    return 1
  }
  if (!existsSync(path)) {
    process.stderr.write(`h7 web: H7_WEB names ${path}, which does not exist\n`)
    return 1
  }
  const gateway = (await import(pathToFileURL(path).href)) as GatewayModule
  return gateway.main(argv, { version: CLIENT_VERSION })
}
