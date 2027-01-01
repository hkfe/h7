// ed25519 keys through WebCrypto (Bun, Node 22+, browsers). A Plan 4 key
// file holds the 32-byte seed; WebCrypto imports it as PKCS#8. The private
// key lives only inside the signer's closure: never exported again, never
// logged.

import { H7Error } from "../errors.js"
import { randomBytes } from "../msgid.js"
import { Codes } from "../gen/errors.js"

const PKCS8_ED25519 = Uint8Array.from([0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20])
const ED25519 = { name: "Ed25519" }

export interface Signer {
  readonly publicKey: Uint8Array
  sign(msg: Uint8Array): Promise<Uint8Array>
}

/** A copy backed by its own ArrayBuffer, as WebCrypto's types want. */
function own(b: Uint8Array): Uint8Array<ArrayBuffer> {
  const out = new Uint8Array(new ArrayBuffer(b.length))
  out.set(b)
  return out
}

function fromBase64Url(s: string): Uint8Array {
  const b64 = s.replace(/-/g, "+").replace(/_/g, "/") + "=".repeat((4 - (s.length % 4)) % 4)
  return Uint8Array.from(atob(b64), (c) => c.charCodeAt(0))
}

/**
 * Reads the public key from an extractable import, then keeps a second,
 * non-extractable import of the same DER for signing, so the kept key can
 * never be exported.
 */
async function importSeed(der: Uint8Array<ArrayBuffer>): Promise<[CryptoKey, Uint8Array]> {
  try {
    const probe = await crypto.subtle.importKey("pkcs8", der, ED25519, true, ["sign"])
    const jwk = await crypto.subtle.exportKey("jwk", probe)
    jwk.d = ""
    if (!jwk.x) throw new Error("no public key in the exported key")
    const key = await crypto.subtle.importKey("pkcs8", der, ED25519, false, ["sign"])
    return [key, fromBase64Url(jwk.x)]
  } catch (e) {
    throw H7Error.sdk(Codes.SDK_KEY, (e as Error).message)
  }
}

export async function signerFromSeed(seed: Uint8Array): Promise<Signer> {
  if (seed.length !== 32) throw H7Error.sdk(Codes.SDK_KEY, `a seed is 32 bytes, got ${seed.length}`)
  const der = new Uint8Array(new ArrayBuffer(48))
  der.set(PKCS8_ED25519)
  der.set(seed, 16)
  const [key, publicKey] = await importSeed(der).finally(() => der.fill(0))
  if (publicKey.length !== 32) throw H7Error.sdk(Codes.SDK_KEY, `a public key of ${publicKey.length} bytes`)
  return { publicKey, sign: async (msg) => new Uint8Array(await crypto.subtle.sign(ED25519, key, own(msg))) }
}

export function newSeed(): Uint8Array {
  return randomBytes(32)
}

/** True only for a valid signature; a malformed key or signature is false, never a throw. */
export async function verify(publicKey: Uint8Array, msg: Uint8Array, sig: Uint8Array): Promise<boolean> {
  if (publicKey.length !== 32 || sig.length !== 64) return false
  try {
    const key = await crypto.subtle.importKey("raw", own(publicKey), ED25519, false, ["verify"])
    return await crypto.subtle.verify(ED25519, key, own(sig), own(msg))
  } catch {
    return false
  }
}

export function toHex(b: Uint8Array): string {
  return Array.from(b, (x) => x.toString(16).padStart(2, "0")).join("")
}

export function fromHex(s: string): Uint8Array {
  if (!/^([0-9a-fA-F]{2})*$/.test(s)) throw H7Error.sdk(Codes.SDK_KEY, "not hex")
  return Uint8Array.from({ length: s.length / 2 }, (_, i) => Number.parseInt(s.slice(i * 2, i * 2 + 2), 16))
}
