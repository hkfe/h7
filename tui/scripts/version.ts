// The H7 version, from the workspace Cargo.toml: the one place it is set.
// scripts/build.ts bakes it into the TUI, so `h7 --version` matches
// `h7-server --version` and the release archives.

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
