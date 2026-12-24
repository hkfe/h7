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
