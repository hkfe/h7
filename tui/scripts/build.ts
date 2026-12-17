// `bun run build`: the TUI as one executable, dist/h7(.exe).

import solidPlugin from "@opentui/solid/bun-plugin"
import { readFileSync } from "node:fs"
import { join } from "node:path"

import { workspaceVersion } from "./version"

const root = join(import.meta.dir, "..")
const version = workspaceVersion(readFileSync(join(root, "..", "Cargo.toml"), "utf8"))
const outfile = join(root, "dist", process.platform === "win32" ? "h7.exe" : "h7")
const result = await Bun.build({
  entrypoints: [join(root, "src", "main.tsx")],
  plugins: [solidPlugin],
  // The user's folder is not ours: its bunfig, .env or tsconfig must not change h7.
  compile: { outfile, autoloadBunfig: false, autoloadDotenv: false, autoloadTsconfig: false, autoloadPackageJson: false },
  // CLIENT_VERSION in src/connection/client.ts.
  define: { "process.env.H7_BUILD_VERSION": JSON.stringify(version) },
  minify: true,
})
if (!result.success) {
  for (const log of result.logs) console.error(log)
  process.exit(1)
}
console.log(`built ${outfile} (h7 ${version})`)
