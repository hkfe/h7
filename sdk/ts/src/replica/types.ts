// Node types from the generated service modules: each module's NODES
// (path, children) and <Node>ViewSchema (replicated properties, field
// number = property number). Plan 8 decision 4: a path is the address
// suffix a node ends with, one kind/{id} pair in 0.6.0, so an address's
// last kind picks its type.

import type { DescMessage } from "@bufbuild/protobuf"

import { Address } from "../address.js"
import * as gen from "../gen/index.js"

export interface NodeType {
  readonly name: string
  readonly path: string
  readonly kind: string
  readonly props: ReadonlyMap<number, string>
}

export class NodeTypes {
  private constructor(
    private readonly named: ReadonlyMap<string, NodeType>,
    private readonly kinds: ReadonlyMap<string, NodeType>,
  ) {}

  /**
   * Reads every module that has NODES; anything else is skipped. Never
   * throws: a client must not die on a schema it half understands. Two node
   * types with the same name or kind (the server's build refuses this) keep
   * the first.
   */
  static fromModules(mods: readonly unknown[]): NodeTypes {
    const named = new Map<string, NodeType>()
    const kinds = new Map<string, NodeType>()
    for (const m of mods) {
      if (typeof m !== "object" || m === null) continue
      const mod = m as Record<string, unknown>
      const nodes = mod.NODES
      if (typeof nodes !== "object" || nodes === null) continue
      for (const [name, info] of Object.entries(nodes as Record<string, unknown>)) {
        const path = (info as { path?: unknown } | null)?.path
        if (typeof path !== "string" || named.has(name)) continue
        const view = mod[`${name}ViewSchema`] as Partial<DescMessage> | undefined
        const fields = Array.isArray(view?.fields) ? view.fields : []
        const kind = path.split("/").at(-2) ?? ""
        const type: NodeType = { name, path, kind, props: new Map(fields.map((f) => [f.number, f.name])) }
        named.set(name, type)
        if (!kinds.has(kind)) kinds.set(kind, type)
      }
    }
    return new NodeTypes(named, kinds)
  }

  byName(name: string): NodeType | undefined {
    return this.named.get(name)
  }

  /** The type of the node an address names, by its last kind; undefined for a bad or node address. */
  forAddress(address: Address | string): NodeType | undefined {
    const a = typeof address === "string" ? Address.tryParse(address) : address
    const kind = a?.kind
    return kind === undefined ? undefined : this.kinds.get(kind)
  }

  /** The property's schema name, or `#<n>` when the type or number is unknown. */
  propName(type: string, n: number): string {
    return this.named.get(type)?.props.get(n) ?? `#${n}`
  }

  propNumber(type: string, name: string): number | undefined {
    for (const [n, p] of this.named.get(type)?.props ?? []) if (p === name) return n
    return undefined
  }

  all(): NodeType[] {
    return [...this.named.values()]
  }
}

let generated: NodeTypes | undefined

/** The node types of every generated service module (computed once). */
export function generatedNodeTypes(): NodeTypes {
  generated ??= NodeTypes.fromModules(Object.values(gen))
  return generated
}
