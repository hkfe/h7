// `bun run build`: the TUI as one executable, dist/h7(.exe).

import solidPlugin from "@opentui/solid/bun-plugin"
import { join } from "node:path"

const root = join(import.meta.dir, "..")
const outfile = join(root, "dist", process.platform === "win32" ? "h7.exe" : "h7")
const result = await Bun.build({
  entrypoints: [join(root, "src", "main.tsx")],
  plugins: [solidPlugin],
  // The user's folder is not ours: its bunfig, .env or tsconfig must not change h7.
  compile: { outfile, autoloadBunfig: false, autoloadDotenv: false, autoloadTsconfig: false, autoloadPackageJson: false },
  minify: true,
})
if (!result.success) {
  for (const log of result.logs) console.error(log)
  process.exit(1)
}
console.log(`built ${outfile}`)
