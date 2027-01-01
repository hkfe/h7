// The H7 version, from the workspace Cargo.toml: the one place it is set.
// scripts/build.ts bakes it into the TUI, so `h7 --version` matches
// `h7-server --version` and the release archives. A nightly names its own
// (H7_BUILD_VERSION), and both add the short commit.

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

/**
 * The version to build as: `H7_BUILD_VERSION` when set (a nightly's, from
 * build.yml), else the Cargo.toml one.
 */
export function buildVersion(env: Record<string, string | undefined>, cargoToml: string): string {
  return word(env.H7_BUILD_VERSION) ?? workspaceVersion(cargoToml)
}

/**
 * The short commit to build with, as h7-server's build.rs finds it:
 * `H7_BUILD_COMMIT`, else `git` (`gitShort`), else the first 7 of
 * `GITHUB_SHA`, else "".
 */
export function buildCommit(env: Record<string, string | undefined>, gitShort: () => string | undefined): string {
  return word(env.H7_BUILD_COMMIT) ?? hex(gitShort()) ?? word(env.GITHUB_SHA)?.slice(0, 7) ?? ""
}

/** One word of semver build metadata, or undefined. */
function word(value: string | undefined): string | undefined {
  const v = value?.trim()
  return v && /^[0-9A-Za-z.-]+$/.test(v) ? v : undefined
}

function hex(value: string | undefined): string | undefined {
  const v = value?.trim()
  return v && /^[0-9a-f]+$/i.test(v) ? v : undefined
}
