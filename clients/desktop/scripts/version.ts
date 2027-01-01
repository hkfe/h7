// The H7 version, from the workspace Cargo.toml: the one place it is set.
// vite.config.ts bakes it into the page, so the hello names the version
// `h7-server --version` does.

/** `[workspace.package] version` in the text of a Cargo.toml. */
export function workspaceVersion(cargoToml: string): string {
  let section = ""
  for (const raw of cargoToml.split(/\r?\n/)) {
    const line = raw.trim()
    const header = /^\[([^\]]+)\]$/.exec(line)
    if (header) {
      section = header[1]!.trim()
      continue
    }
    const version = /^version\s*=\s*"([^"]+)"/.exec(line)
    if (section === "workspace.package" && version) return version[1]!
  }
  throw new Error("no [workspace.package] version in Cargo.toml")
}

/** True when `says`, the line `h7-server --version` printed, is that of `version`; a build that knows its commit names it after a `+`. */
export function isServer(says: string | undefined, version: string): boolean {
  const [name, built, ...more] = (says ?? "").split(" ")
  return name === "h7-server" && more.length === 0 && built?.replace(/\+[0-9a-f]+$/, "") === version
}

/** Below 0 when version `a` is older than `b`, by number: 2.4 is older than 2.35. */
export function compareVersions(a: string, b: string): number {
  const [left, right] = [a.split(".").map(Number), b.split(".").map(Number)]
  for (let i = 0; i < Math.max(left.length, right.length); i++) {
    const by = (left[i] ?? 0) - (right[i] ?? 0)
    if (by !== 0) return by
  }
  return 0
}
