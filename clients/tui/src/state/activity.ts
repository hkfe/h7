// What a running turn does now, in a word or two for the working line.

import { running } from "../view/tools"
import type { Item } from "../view/transcript"

/** What the turn does, from its last item: `Thinking`, `Running pytest`, `Editing app.ts`. */
export function activityOf(last: Item | undefined): string {
  if (last?.kind === "tool" && running(last.tool)) {
    const input = (last.tool.input ?? {}) as Record<string, unknown>
    const str = (k: string) => (typeof input[k] === "string" ? (input[k] as string) : "")
    const base = (path: string) => path.split(/[\\/]/).pop() ?? path
    switch (last.tool.name) {
      case "Bash":
      case "PowerShell": {
        const words = str("command").trim().split(/\s+/)
        const skip = new Set(["python", "python3", "py", "-m", "uv", "run", "npx", "bunx", "sudo"])
        const word = words.find((w) => !skip.has(w)) ?? words[0] ?? ""
        return word ? `Running ${base(word)}` : "Running"
      }
      case "Read":
        return `Reading ${base(str("file_path"))}`
      case "Edit":
      case "MultiEdit":
        return `Editing ${base(str("file_path"))}`
      case "Write":
        return `Writing ${base(str("file_path"))}`
      case "Grep":
      case "Glob":
      case "WebSearch":
        return "Searching"
      case "WebFetch":
        return "Fetching"
      case "Task":
      case "Agent":
        return "Delegating"
      default:
        return "Working"
    }
  }
  if (last?.kind === "assistant" && !last.done) return "Writing"
  return "Thinking"
}
