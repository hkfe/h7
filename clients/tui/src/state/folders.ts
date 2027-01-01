// Threads grouped by folder (owner decision, 28 Dec): the threads list
// (ctrl+b) and the chat picker (ctrl+r, /resume) put each folder's threads
// under one heading, each folder where its first thread is.

/**
 * One folder however it is spelled, as a key: on Windows `C:/repo/` is
 * `C:\repo`, and a share's `\\host` keeps its two separators; elsewhere
 * only `/` separates. Case does not count on Windows and macOS, as
 * h7-history matches folders. `.` and `..` parts go, as the server tidies a
 * folder.
 */
export function folderKey(folder: string, platform: string = process.platform): string {
  const windows = platform === "win32"
  const caseless = windows || platform === "darwin"
  let slashed = windows ? folder.replace(/[\\/]+/g, "/") : folder.replace(/\/+/g, "/")
  if (windows && /^[\\/]{2}[^\\/]/.test(folder)) slashed = `/${slashed}`
  if (caseless) slashed = slashed.toLowerCase()
  slashed = tidy(slashed)
  // A root keeps its separator: `/` is not no folder.
  return /^([a-z]:)?\/$/i.test(slashed) ? slashed : slashed.replace(/\/$/, "")
}

/** `slashed` without `.` and `..` parts; `..` at the root stays there. */
function tidy(slashed: string): string {
  const root = /^([a-z]:)?\/*/i.exec(slashed)![0]
  const out: string[] = []
  for (const part of slashed.slice(root.length).split("/")) {
    if (part === "" || part === ".") continue
    if (part !== "..") out.push(part)
    else if (out.length > 0 && out.at(-1) !== "..") out.pop()
    else if (root === "") out.push(part)
  }
  return root + out.join("/") || "."
}

/** A folder as a heading: under the home folder, `~/...`. */
export function folderLabel(cwd: string, home: string): string {
  if (cwd === "") return "no folder"
  const norm = (p: string) => p.replace(/\\/g, "/").replace(/\/+$/, "")
  const c = norm(cwd)
  const h = home ? norm(home) : ""
  if (h && (c === h || c.toLowerCase().startsWith(`${h.toLowerCase()}/`))) return `~${c.slice(h.length)}`
  return c
}

/**
 * `ordered` grouped by folder, each folder where its first item is: the
 * folder (as the first item of it spells it) and its items, in order.
 */
export function byFolder<T>(ordered: readonly T[], folderOf: (t: T) => string): { folder: string; items: T[] }[] {
  const groups = new Map<string, { folder: string; items: T[] }>()
  for (const t of ordered) {
    const folder = folderOf(t)
    const key = folderKey(folder)
    const group = groups.get(key)
    if (group) group.items.push(t)
    else groups.set(key, { folder, items: [t] })
  }
  return [...groups.values()]
}
