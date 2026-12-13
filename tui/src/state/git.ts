// The git branch of a folder, read from `.git/HEAD` (no git process).

import { readFileSync, statSync } from "node:fs"
import { dirname, isAbsolute, join, resolve } from "node:path"

/** The branch checked out in `folder`, a short commit id when detached, or `undefined` outside a repo. */
export function gitBranch(folder: string): string | undefined {
  let dir = resolve(folder)
  for (;;) {
    const dotGit = join(dir, ".git")
    try {
      let gitDir = dotGit
      if (statSync(dotGit).isFile()) {
        // A worktree or submodule: `gitdir: <path>`.
        const target = /^gitdir:\s*(.+)$/m.exec(readFileSync(dotGit, "utf8"))?.[1]?.trim()
        if (!target) return undefined
        gitDir = isAbsolute(target) ? target : join(dir, target)
      }
      const head = readFileSync(join(gitDir, "HEAD"), "utf8").trim()
      const ref = /^ref:\s*refs\/heads\/(.+)$/.exec(head)?.[1]
      return ref ?? (/^[0-9a-f]{7,}$/.test(head) ? head.slice(0, 7) : undefined)
    } catch {
      // No `.git` here: try the parent.
    }
    const parent = dirname(dir)
    if (parent === dir) return undefined
    dir = parent
  }
}
