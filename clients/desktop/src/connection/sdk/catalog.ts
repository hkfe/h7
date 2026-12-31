// The catalog as the page reads it. A thread has a Selection node only once
// something was picked for it; before that its Thread node says what it runs
// on, so a new chat has its lists and marks from the start.

import { Catalog, type Replica, type Selection } from "@h7/client"

import type { CatalogPick } from "./types"

type Thread = Parameters<Catalog["selection"]>[0]

/** The provider of a thread's backend: `claude.k7fm2q9x`, another account, is one of `claude`'s, whose lists it has. */
export const providerOf = (backend: string): string => backend.split(".", 1)[0]!

export class PageCatalog extends Catalog {
  constructor(
    private readonly nodes: Replica,
    warnings: ConstructorParameters<typeof Catalog>[1],
  ) {
    super(nodes, warnings)
  }

  /** What was picked for the thread, else what it runs on now. */
  override selection(thread: Thread): Selection | undefined {
    return super.selection(thread) ?? this.running(thread)
  }

  /** Whether agent `id` can take a chat over, with its conversation. */
  takesOver(id: string): boolean {
    return this.nodes.nodes().some((n) => n.type === "Provider" && n.address.endsWith(`/provider/${id}`) && n.props.get("takes_over") === true)
  }

  /** `pick` as the server takes it: it knows a thread's provider and model only from an earlier pick, so the first one names them. */
  named(thread: string, pick: CatalogPick): CatalogPick {
    if (pick.provider !== undefined || super.selection(thread)) return pick
    const now = this.running(thread)
    if (!now) return pick
    const model = pick.model ?? (now.model || undefined)
    return { ...pick, provider: now.provider, ...(model === undefined ? {} : { model }) }
  }

  /** From the Thread node: its backend, its model if the catalog lists it (else the provider's default), its mode and effort. */
  private running(thread: Thread): Selection | undefined {
    const props = this.nodes.node(thread.toString())?.props
    const text = (name: string) => {
      const value = props?.get(name)
      return typeof value === "string" ? value : ""
    }
    const provider = providerOf(text("backend"))
    if (provider === "") return undefined
    const models = this.models({ provider })
    const model = models.find((m) => m.id === text("model")) ?? models.find((m) => m.default) ?? models[0]
    const options: Record<string, string> = {}
    for (const id of ["mode", "effort"]) if (text(id) !== "") options[id] = text(id)
    return { provider, model: model?.id ?? "", options }
  }
}
