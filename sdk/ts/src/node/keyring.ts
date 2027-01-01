// The node's own key, as this home's keyring lists it (Plan 4):
// <H7_HOME>/identity/known.toml, `[[key]]` tables of `petname`, `kind` and
// `public` (64 hex). The server writes its node key there under the node's
// name at start; a client passes it to H7Client.connect as `server.key`, so
// it signs nothing for another program that holds the endpoint. Node and
// Bun only.

import { readFile } from "node:fs/promises"
import { join } from "node:path"

import type { Address } from "../address.js"
import { H7Error } from "../errors.js"
import type { ExpectedServer } from "../wire/handshake.js"
import { fromHex } from "../wire/keys.js"
import { Codes } from "../gen/errors.js"

export function knownKeysPath(home: string): string {
  return join(home, "identity", "known.toml")
}

/** A `key = "value"` (or 'value') line's value, a trailing comment allowed. */
function field(block: string, key: string): string | undefined {
  const m = new RegExp(`^[ \\t]*${key}[ \\t]*=[ \\t]*(?:"([^"\\\\]*)"|'([^']*)')[ \\t]*(?:#.*)?$`, "m").exec(block)
  return m ? (m[1] ?? m[2]) : undefined
}

/** The bodies of the file's `[[key]]` tables; any other table ends one. */
function keyTables(text: string): string[] {
  const out: string[] = []
  let current: string[] | undefined
  for (const line of text.split(/\r?\n/)) {
    const header = /^[ \t]*\[/.test(line)
    if (header) {
      if (current) out.push(current.join("\n"))
      current = /^[ \t]*\[\[[ \t]*key[ \t]*\]\][ \t]*(?:#.*)?$/.test(line) ? [] : undefined
    } else current?.push(line)
  }
  if (current) out.push(current.join("\n"))
  return out
}

/**
 * The public key of `node` in `text` (a known.toml): the `[[key]]` of kind
 * "node" whose petname is the node's name. Throws h7/sdk_node_key when
 * there is none, or its key is not 64 hex characters.
 */
export function nodeKeyIn(text: string, node: Address, where = "identity/known.toml"): Uint8Array {
  const entry = keyTables(text).find((t) => field(t, "kind") === "node" && field(t, "petname") === node.node)
  if (!entry) throw H7Error.sdk(Codes.SDK_NODE_KEY, `${where} lists no node key named ${node.node}`)
  const hex = field(entry, "public") ?? ""
  if (!/^[0-9a-fA-F]{64}$/.test(hex)) throw H7Error.sdk(Codes.SDK_NODE_KEY, `${where}: the key of ${node.node} is not 64 hex characters`)
  return fromHex(hex)
}

/**
 * The node's key from `<home>/identity/known.toml`. A missing or unreadable
 * file throws h7/sdk_node_key with the file system's code (ENOENT, say) as
 * its cause.
 */
export async function loadNodeKey(home: string, node: Address): Promise<Uint8Array> {
  const path = knownKeysPath(home)
  let text: string
  try {
    text = await readFile(path, "utf8")
  } catch (e) {
    const code = (e as { code?: unknown }).code
    const err = H7Error.sdk(Codes.SDK_NODE_KEY, `${path}: ${(e as Error).message}`)
    throw typeof code === "string" ? new H7Error(err.code, err.message, { next: err.next, cause: code }) : err
  }
  return nodeKeyIn(text, node, path)
}

/** The ExpectedServer for `node` on this home, for H7Client.connect's `server`. */
export async function expectedServer(home: string, node: Address): Promise<ExpectedServer> {
  return { node, key: await loadNodeKey(home, node) }
}
