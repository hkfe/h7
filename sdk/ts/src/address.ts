// h7://<owner>/<node>/<kind>/<id>[/<kind>/<id>...] (spec 4), with the
// same rules as h7-kernel's Address (Plan 1A).

import { H7Error } from "./errors.js"
import { Codes } from "./gen/errors.js"

export const SCHEME = "h7://"
const MAX_SEGMENT = 128
const NODE_KIND = "node"
const SEGMENT = /^[A-Za-z0-9._~-]+$/

function segmentOk(s: string): boolean {
  return s.length > 0 && s.length <= MAX_SEGMENT && s !== "." && s !== ".." && SEGMENT.test(s)
}

export class Address {
  private constructor(
    readonly owner: string,
    readonly node: string,
    readonly path: readonly (readonly [string, string])[],
  ) {}

  static parse(s: string): Address {
    const a = Address.tryParse(s)
    if (!a) throw H7Error.sdk(Codes.SDK_BAD_ADDRESS, JSON.stringify(s))
    return a
  }

  static tryParse(s: string): Address | undefined {
    if (!s.startsWith(SCHEME)) return undefined
    const segs = s.slice(SCHEME.length).split("/")
    if (segs.length < 2 || !segs.every(segmentOk)) return undefined
    const rest = segs.slice(2)
    if (rest.length % 2 !== 0) return undefined
    const path: (readonly [string, string])[] = []
    for (let i = 0; i < rest.length; i += 2) {
      const kind = rest[i] as string
      if (kind === NODE_KIND) return undefined
      path.push([kind, rest[i + 1] as string])
    }
    return new Address(segs[0] as string, segs[1] as string, path)
  }

  static node(owner: string, node: string): Address {
    return Address.parse(`${SCHEME}${owner}/${node}`)
  }

  child(kind: string, id: string): Address {
    if (kind === NODE_KIND || !segmentOk(kind) || !segmentOk(id)) throw H7Error.sdk(Codes.SDK_BAD_ADDRESS, `${kind}/${id}`)
    return new Address(this.owner, this.node, [...this.path, [kind, id]])
  }

  parent(): Address | undefined {
    return this.path.length === 0 ? undefined : new Address(this.owner, this.node, this.path.slice(0, -1))
  }

  get kind(): string | undefined {
    return this.path.at(-1)?.[0]
  }

  get id(): string | undefined {
    return this.path.at(-1)?.[1]
  }

  isNode(): boolean {
    return this.path.length === 0
  }

  nodeAddress(): Address {
    return new Address(this.owner, this.node, [])
  }

  isWithin(ancestor: Address): boolean {
    if (this.owner !== ancestor.owner || this.node !== ancestor.node || ancestor.path.length > this.path.length) return false
    return ancestor.path.every(([k, i], n) => this.path[n]?.[0] === k && this.path[n]?.[1] === i)
  }

  equals(other: Address): boolean {
    return this.toString() === other.toString()
  }

  toString(): string {
    return `${SCHEME}${this.owner}/${this.node}${this.path.map(([k, i]) => `/${k}/${i}`).join("")}`
  }
}
