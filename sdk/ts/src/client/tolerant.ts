// Tolerant readers over replica values (client parity design section 4).
// Clients ignore unknown fields: a reader never throws, ignores keys it was
// not asked for, and gives the fallback for a missing value or a value of
// the wrong type.

// TODO: import `Prop` from "../replica/value.js" once the replica lands on
// core-0.6. Until then this is a copy of the same alias.
export type Prop = null | boolean | number | bigint | string | Uint8Array | readonly Prop[] | { readonly [key: string]: Prop }

/** A dict value: string keys to values. */
export type Dict = { readonly [key: string]: Prop }

const NO_ITEMS: readonly Prop[] = Object.freeze([])
const NO_KEYS: Dict = Object.freeze({})

export function str(p: Prop | undefined, fallback = ""): string {
  return typeof p === "string" ? p : fallback
}

export function bool(p: Prop | undefined, fallback = false): boolean {
  return typeof p === "boolean" ? p : fallback
}

/** A number. A bigint (an integer past 2^53) is not one: it gives the fallback. */
export function num(p: Prop | undefined, fallback = 0): number {
  return typeof p === "number" ? p : fallback
}

export function list(p: Prop | undefined, fallback: readonly Prop[] = NO_ITEMS): readonly Prop[] {
  return Array.isArray(p) ? p : fallback
}

function isDict(p: Prop | undefined): p is Dict {
  return typeof p === "object" && p !== null && !Array.isArray(p) && !(p instanceof Uint8Array)
}

export function dict(p: Prop | undefined, fallback: Dict = NO_KEYS): Dict {
  return isDict(p) ? p : fallback
}

/** The value under `key`, or undefined when `d` is not a dict or has no such key of its own. */
export function field(d: Prop | undefined, key: string): Prop | undefined {
  return isDict(d) && Object.hasOwn(d, key) ? d[key] : undefined
}
