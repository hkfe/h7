// The H7 version this window was built as.

/**
 * The H7 version. scripts/build.ts sets it: a nightly's version, else the
 * workspace Cargo.toml's. An unbuilt TUI (bun src/main.tsx, the tests)
 * says "dev".
 */
export const CLIENT_VERSION: string = process.env.H7_BUILD_VERSION ?? "dev"

/** The short commit scripts/build.ts built, or "" when it found none. */
export const BUILD_COMMIT: string = process.env.H7_BUILD_COMMIT ?? ""

/**
 * What `h7 --version` prints: two words, the commit as semver build
 * metadata when there is one (`h7 0.6.0-dev+abc1234`), as h7-server does.
 * packaging/h7up/core.py reads it.
 */
export function versionLine(version: string = CLIENT_VERSION, commit: string = BUILD_COMMIT): string {
  return commit ? `h7 ${version}+${commit}` : `h7 ${version}`
}
