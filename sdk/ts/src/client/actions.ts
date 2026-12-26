// Shared action ids for keybindings. The registry is generated from the schema
// (src/gen/actions.ts); keys stay local to each client, but every client binds
// them to these ids. Never add a hand list of ids here.
import { ACTIONS, type ActionId } from "../gen/actions.js"

export { ACTIONS, type ActionId }

/** What a client shows for an action: the server's own label and help text. */
export interface ActionInfo {
  id: ActionId
  label: string
  help: string
  scope?: string
}

/** True when `s` names an action in the registry this client was built with. */
export function isActionId(s: string): s is ActionId {
  return Object.hasOwn(ACTIONS, s)
}

/** The server wording for one action. */
export function actionInfo(id: ActionId): ActionInfo {
  const entry: { label: string; doc: string; scope?: string } = ACTIONS[id]
  const info: ActionInfo = { id, label: entry.label, help: entry.doc }
  if (entry.scope !== undefined) info.scope = entry.scope
  return info
}

/** A client key map checked against the registry. */
export interface KeyBindings<K> {
  /** Each key to the action it triggers. */
  byKey: Map<K, ActionId>
  /** Ids in the map that this registry does not know, in map order. */
  unknown: string[]
}

/**
 * Check a client's local key map against the registry. Ids the registry does
 * not know go to `unknown` instead of throwing, so a key map written for a
 * newer registry still loads. A key bound twice keeps its first action.
 */
export function bindKeys<K>(map: Partial<Record<ActionId, K[]>>): KeyBindings<K> {
  const byKey = new Map<K, ActionId>()
  const unknown: string[] = []
  for (const [id, keys] of Object.entries(map) as [string, K[] | undefined][]) {
    if (!isActionId(id)) {
      unknown.push(id)
      continue
    }
    for (const key of keys ?? []) {
      if (!byKey.has(key)) byKey.set(key, id)
    }
  }
  return { byKey, unknown }
}
