// `bun run build`: the TUI as one executable, dist/h7(.exe).

import solidPlugin from "@opentui/solid/bun-plugin"
import { spawnSync } from "node:child_process"
import { existsSync, readFileSync } from "node:fs"
import { join } from "node:path"

import { buildCommit, buildVersion } from "./version"

const root = join(import.meta.dir, "..")
const version = buildVersion(process.env, readFileSync(join(root, "..", "..", "Cargo.toml"), "utf8"))
const commit = buildCommit(process.env, () => {
  const git = spawnSync("git", ["rev-parse", "--short=7", "HEAD"], { cwd: root, encoding: "utf8", windowsHide: true })
  return git.status === 0 ? git.stdout : undefined
})
const outfile = join(root, "dist", process.platform === "win32" ? "h7.exe" : "h7")
// OpenTUI loads its native library from one package per platform, and npm
// installs only this machine's. On Linux the musl one is chosen at run time
// (OPENTUI_LIBC), so the bundler still sees its import: leave out the
// packages that are not installed.
const core = JSON.parse(readFileSync(join(root, "node_modules", "@opentui", "core", "package.json"), "utf8"))
const missing = Object.keys(core.optionalDependencies ?? {}).filter(
  (name) => name.startsWith("@opentui/core-") && !existsSync(join(root, "node_modules", name)),
)
// The Bun that runs this build is the one embedded, and on x64 npm installs
// the build that needs AVX2: x64 executables embed the baseline build, which
// runs on any x86-64 CPU.
const os = process.platform === "win32" ? "windows" : process.platform
const target = process.arch === "x64" ? (`bun-${os}-x64-baseline` as Bun.Build.CompileTarget) : undefined
const result = await Bun.build({
  entrypoints: [join(root, "src", "main.tsx")],
  plugins: [solidPlugin],
  // The user's folder is not ours: its bunfig, .env or tsconfig must not change h7.
  compile: {
    outfile,
    ...(target ? { target } : {}),
    autoloadBunfig: false,
    autoloadDotenv: false,
    autoloadTsconfig: false,
    autoloadPackageJson: false,
  },
  external: missing,
  // CLIENT_VERSION and BUILD_COMMIT in src/version.ts.
  define: {
    "process.env.H7_BUILD_VERSION": JSON.stringify(version),
    "process.env.H7_BUILD_COMMIT": JSON.stringify(commit),
  },
  minify: true,
})
if (!result.success) {
  for (const log of result.logs) console.error(log)
  process.exit(1)
}
console.log(`built ${outfile} (h7 ${version}${commit ? `+${commit}` : ""})`)
