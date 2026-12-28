// The `/` menu: the commands the server lists in the catalog, in its order
// (`@h7/client`'s `commands(filter)`). Which command a name runs, and
// where each comes from, is the server's to say; here only what is typed.

/** The word being typed when the input is a bare `/word`, else `undefined`. */
export function query(input: string): string | undefined {
  if (!input.startsWith("/")) return undefined
  const word = input.slice(1)
  return /\s/.test(word) ? undefined : word
}

/** `/name args` split; `undefined` when the text is not a command. */
export function parseCommand(text: string): { name: string; args: string } | undefined {
  if (!text.startsWith("/")) return undefined
  const match = /^\/(\S+)(?:\s+([\s\S]*))?$/.exec(text)
  if (!match) return undefined
  return { name: match[1]!, args: (match[2] ?? "").trim() }
}

/** A row of the menu: a command as far as finding a name needs it. */
type Named = { name: string }

/**
 * The command named what is typed, or -1: one named it in the same case
 * first, else in any case.
 */
function named(entries: readonly Named[], typed: string): number {
  const at = entries.findIndex((c) => c.name === typed)
  if (at >= 0) return at
  const q = typed.toLowerCase()
  return entries.findIndex((c) => c.name.toLowerCase() === q)
}

/**
 * Where the menu's highlight starts: on the command named exactly what is
 * typed, else the first whose name starts with it (the server's filter also
 * matches descriptions, listed in its order), else the first.
 */
export function exactAt(entries: readonly Named[] | undefined, typed: string | undefined): number {
  if (!entries || typed === undefined) return 0
  const at = named(entries, typed)
  if (at >= 0) return at
  const q = typed.toLowerCase()
  return Math.max(0, entries.findIndex((c) => c.name.toLowerCase().startsWith(q)))
}

/**
 * The command named exactly what is typed, in the same case, or -1: none
 * is highlighted. The server matches names in the same case, so Enter on
 * another case's row would run what the typed text does not.
 */
export function exactOnly(entries: readonly Named[], typed: string | undefined): number {
  return typed === undefined ? -1 : entries.findIndex((c) => c.name === typed)
}
