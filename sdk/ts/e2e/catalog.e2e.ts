// Driven by server/h7-server/tests/catalog_e2e.rs: the real 0.6 server
// (serve's Server, with fake backends offering their providers) and this
// client over the local pipe. Prints PASS, or FAIL <why>.
//
// It checks what a client draws from: the catalog's providers, each
// provider's models with their effort options, the commands, and a model
// id that is not an address segment (`opus[1m]`) read back whole. And that
// a service's own events arrive.

import { Catalog } from "../src/client/catalog.js"
import { H7Client } from "../src/client/client.js"
import { followEvent } from "../src/client/events.js"
import { AccountsClient } from "../src/gen/accounts.js"
import { UsageClient } from "../src/gen/usage.js"
import { Address } from "../src/address.js"
import { dialEndpoint } from "../src/node/endpoint.js"
import { loadClientSigner } from "../src/node/keyfile.js"

const env = (k: string) => {
  const v = process.env[k]
  if (!v) throw new Error(`${k} is not set`)
  return v
}

const say = (line: string) => void process.stdout.write(`${line}\n`)

/** Waits up to 60 s (slow Windows runners) for `f`. */
async function until(what: string, f: () => boolean) {
  for (let i = 0; i < 6000; i++) {
    if (f()) return
    await Bun.sleep(10)
  }
  throw new Error(`timed out waiting for ${what}`)
}

function expectEq(what: string, got: unknown, want: unknown) {
  const [g, w] = [JSON.stringify(got), JSON.stringify(want)]
  if (g !== w) throw new Error(`${what}: got ${g}, want ${w}`)
}

async function main() {
  const c = await H7Client.connect({
    endpoint: env("H7_E2E_ENDPOINT"),
    client: Address.parse(env("H7_E2E_CLIENT")),
    signer: await loadClientSigner(env("H7_E2E_HOME"), "tui-1"),
    // H7Client dials WebSocket only unless told; the endpoint here is the
    // local pipe, which only the Node dialer knows.
    dial: dialEndpoint,
  })
  const tree = c.tree("**")
  await tree.ready
  const catalog = new Catalog(tree.replica, tree.warnings)

  await until("three providers, claude with two models", () => {
    const ps = catalog.providers()
    return ps.length === 3 && catalog.models({ provider: "claude" }).length === 2 && catalog.models({ provider: "codex" }).length === 1
  })
  expectEq(
    "providers",
    catalog.providers().map((p) => [p.id, p.enabled, p.reason ?? null]),
    [
      ["claude", true, null],
      ["codex", true, null],
      ["acp", false, "no agent is set up"],
    ],
  )

  const claude = catalog.models({ provider: "claude" })
  expectEq("claude models", claude.map((m) => [m.id, m.default]), [["opus", true], ["opus[1m]", false]])
  for (const m of claude) {
    const effort = m.options.find((o) => o.id === "effort")
    if (!effort) throw new Error(`${m.id} has no effort option`)
    expectEq(`${m.id} efforts`, effort.choices.map((ch) => ch.value), ["low", "high"])
    expectEq(`${m.id} effort source`, effort.source, "provider:claude")
  }
  const [codex] = catalog.models({ provider: "codex" })
  expectEq("codex efforts", codex?.options.find((o) => o.id === "effort")?.choices.map((ch) => ch.value), ["low", "high"])

  const names = (source: string) => catalog.commands({ source }).map((cmd) => cmd.name)
  if (!names("builtin").includes("help")) throw new Error(`no builtin help: ${names("builtin").join(",")}`)
  expectEq("claude skills", names("skill:claude"), ["review"])

  // An event of a service at its own address: the watcher of the accounts
  // tells of a change this client made.
  let told = 0
  let subscribed = 0
  const stop = followEvent(c.transport, "accounts", "changed", () => told++)
  const accounts = new AccountsClient(c.transport)
  await until("accounts.changed", () => {
    // The subscription may open after the first change: change it again.
    if (subscribed++ % 300 === 0) void accounts.agree({ from: "claude.k7fm2q9x", to: "claude", on: subscribed % 600 === 1 }).catch((e) => say(`agree: ${e}`))
    return told > 0
  })
  stop()
  expectEq("plan limits", (await new UsageClient(c.transport).limits({})).limits, [])

  const warned = tree.warnings.current()
  if (warned.length > 0) throw new Error(`catalog warnings: ${JSON.stringify(warned)}`)
  await c.close()
  say("PASS")
}

main().then(
  () => process.exit(0),
  (e: Error) => {
    say(`FAIL ${String(e?.message ?? e).replace(/\n/g, " ")}`)
    process.exit(1)
  },
)
