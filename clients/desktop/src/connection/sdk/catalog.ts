// The catalog as the page reads it. A thread has a Selection node only once
// something was picked for it; before that its Thread node says what it runs
// on, so a new chat has its lists and marks from the start.

import { Catalog, loginOf, type Prop, type Replica, routeFromProp, type Selection } from "@h7/client"

import type { CatalogPick } from "./types"

type Thread = Parameters<Catalog["selection"]>[0]

/** What a login is called when the server's list does not have it. An id is never shown. */
export const UNKNOWN_ACCOUNT = "unknown account"

/** Whether `login` is its provider's main one. */
export const isMain = (login: string): boolean => !login.includes(".")

/** The provider of a thread's backend: `claude.k7fm2q9x`, another account, is one of `claude`'s, whose lists it has. */
export const providerOf = (backend: string): string => backend.split(".", 1)[0]!

/** The login a Thread node's properties say it runs on: its `route` names the account, its `backend` only the provider. */
export function loginFrom(props: { get(name: string): Prop | undefined } | undefined): string | undefined {
  const route = routeFromProp(props?.get("route"))
  if (route) return loginOf(route)
  const backend = props?.get("backend")
  return typeof backend === "string" && backend !== "" ? backend : undefined
}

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

  /** What the catalog calls the added account `login` (`claude.k7fm2q9x`): its provider lists its accounts by the part after the dot. */
  accountLabel(login: string): string | undefined {
    const dot = login.indexOf(".")
    if (dot < 0) return undefined
    const account = login.slice(dot + 1)
    return this.providers().find((p) => p.id === providerOf(login))?.accounts.find((a) => a.id === account)?.label || undefined
  }

  /** Whether agent `id` can take a chat over, with its conversation. */
  takesOver(id: string): boolean {
    return this.nodes.nodes().some((n) => n.type === "Provider" && n.address.endsWith(`/provider/${id}`) && n.props.get("takes_over") === true)
  }

  /**
   * `pick` as the server takes it: it knows a thread's provider and model
   * only from an earlier pick, so the first one names them. A later one
   * names the provider only to change it: the server keeps the one there is
   * then, with its account, whatever this window has not heard of yet. The
   * first one asks for the same with `keepLogin`; without it the core asks
   * the user.
   */
  named(thread: string, pick: CatalogPick): CatalogPick {
    const held = super.selection(thread)
    if (held && held.provider === pick.provider) {
      const { provider: _, ...rest } = pick
      return rest
    }
    const now = held ? undefined : this.running(thread)
    if (!now || (pick.provider !== undefined && pick.provider !== now.provider)) return pick
    const model = pick.model ?? (now.model || undefined)
    return { ...pick, provider: now.provider, ...(model === undefined ? {} : { model }), keepLogin: true }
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
