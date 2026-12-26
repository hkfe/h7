// Shared action ids for keybindings (client parity, design section 5). The
// registry is generated from the schema (src/gen/actions.ts); keys stay local
// to each client, but every client binds them to these ids. Never add a hand
// list of ids here. Clients import all of this from the package root.
import { ACTIONS, type ActionId } from "../gen/actions.js"
import { CAPABILITIES, type Capability } from "../gen/capabilities.js"

export { ACTIONS, type ActionId }

/** What a client shows for an action: the server's own label and help text. */
export interface ActionInfo {
  id: ActionId
  /** The schema service the action belongs to. */
  service: string
  label: string
  help: string
  /** The capability the server must list for the action to show; see `actionCapability`. */
  capability: Capability | null
}

/** True when `s` names an action in the registry this client was built with. */
export function isActionId(s: string): s is ActionId {
  return Object.hasOwn(ACTIONS, s)
}

/**
 * The capability id that gates an action: the generated `<service>.v<major>`
 * entry for the action's service. Null when the generated list has no entry
 * for that service, so the action is not gated. The id is looked up in the
 * generated list, never built here, so the major version comes from the schema.
 */
export function actionCapability(id: ActionId): Capability | null {
  const prefix = `${ACTIONS[id].service}.v`
  return CAPABILITIES.find((c) => c.startsWith(prefix) && /^\d+$/.test(c.slice(prefix.length))) ?? null
}

/** The server wording for one action, with its service and capability. */
export function actionInfo(id: ActionId): ActionInfo {
  const entry = ACTIONS[id]
  return { id, service: entry.service, label: entry.label, help: entry.doc, capability: actionCapability(id) }
}

/** The part of `Capabilities` that `availableActions` needs. */
export interface CapabilitySet {
  has(id: string): boolean
}

/**
 * The actions a client may show for this server, in registry order: those not
 * gated, plus those whose capability the server listed in its hello reply.
 */
export function availableActions(caps: CapabilitySet): ActionId[] {
  return (Object.keys(ACTIONS) as ActionId[]).filter((id) => {
    const cap = actionCapability(id)
    return cap === null || caps.has(cap)
  })
}

/** One key that a key map bound to more than one action. */
export interface KeyConflict<K> {
  key: K
  /** The action the key triggers: the first one bound, in map order. */
  kept: ActionId
  /** The later action that lost the key. */
  dropped: ActionId
}

/** A client key map checked against the registry. */
export interface KeyBindings<K> {
  /** Each key to the action it triggers. */
  byKey: Map<K, ActionId>
  /** Ids in the map that this registry does not know, in map order. */
  unknown: string[]
  /** Keys bound to more than one action, one entry per dropped binding, in map order. */
  conflicts: KeyConflict<K>[]
}

/**
 * Check a client's local key map against the registry. Ids the registry does
 * not know go to `unknown` instead of throwing, so a key map written for a
 * newer registry still loads. A key bound to two actions keeps the first one in
 * map order, and each lost binding goes to `conflicts` so the client can warn.
 */
export function bindKeys<K>(map: Partial<Record<ActionId, K[]>>): KeyBindings<K> {
  const byKey = new Map<K, ActionId>()
  const unknown: string[] = []
  const conflicts: KeyConflict<K>[] = []
  for (const [id, keys] of Object.entries(map) as [string, K[] | undefined][]) {
    if (!isActionId(id)) {
      unknown.push(id)
      continue
    }
    for (const key of keys ?? []) {
      const kept = byKey.get(key)
      if (kept === undefined) byKey.set(key, id)
      else if (kept !== id) conflicts.push({ key, kept, dropped: id })
    }
  }
  return { byKey, unknown, conflicts }
}
