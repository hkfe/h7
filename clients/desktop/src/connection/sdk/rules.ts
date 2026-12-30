// "Don't ask again" on H7 0.6: `thread.approve` takes only yes or no. Each
// ask also has a Prompt node on its thread (a subagent's ask too), whose
// choices say where a rule may be kept: the rule is kept by answering that
// prompt. The node does not name its ask, so the two are matched by the
// question the server makes of the tool and its input.

import type { ApproveScope } from "../../protocol"
import { ServerError } from "../client"
import type { Host } from "./host"
import { toServerError } from "./errors"

/** Where a rule may be kept for an ask, and what answers it. */
export interface Keeps {
  /** The prompt's address. */
  prompt: string
  scopes: ApproveScope[]
  /** What the rule covers, in a few words that go on with a place ("this session"). */
  covers: string
}

export interface AskOf {
  tool: string
  input: unknown
}

/** What a choice that keeps a rule starts with (server/threads approve.rs `ALWAYS`). */
const ALWAYS = "always:"
const SCOPES: readonly ApproveScope[] = ["session", "folder", "global"]

/** The question of an ask's prompt (server/threads approve.rs `summary`). */
export function questionOf({ tool, input }: AskOf): string {
  const fields = typeof input === "object" && input !== null ? (input as Record<string, unknown>) : {}
  const what = ["command", "file_path", "url", "path"].map((name) => fields[name]).find((value) => typeof value === "string")
  return what ? `Allow ${tool}: ${what}?` : `Allow ${tool}?`
}

/** What the server's rule for `tool` covers (server/threads approval/rules.rs `for_request`): it does not say so itself. */
function covers(tool: string): string {
  if (tool === "Bash" || tool === "PowerShell") return "this command with any arguments,"
  if (["Read", "Edit", "MultiEdit", "Write", "NotebookEdit", "Patch"].includes(tool)) return `${tool} in this file's folder,`
  if (tool === "WebFetch") return "WebFetch of the same site,"
  return `any use of ${tool},`
}

export class Rules {
  constructor(private readonly host: Host) {}

  /** Where a rule may be kept for `ask` of `thread`; none when the server offers none, or two prompts ask the same. */
  keeps(thread: string, ask: AskOf): Keeps | undefined {
    const question = questionOf(ask)
    const same = this.host.ofType("Prompt").filter(({ address, props }) => {
      const status = props.get("status") ?? ""
      return address.startsWith(`${thread}/prompt/`) && (status === "" || status === "open") && props.get("question") === question
    })
    const [prompt] = same
    const choices = prompt?.props.get("choices")
    if (!prompt || same.length > 1 || !Array.isArray(choices)) return undefined
    const scopes = SCOPES.filter((scope) => choices.includes(ALWAYS + scope))
    return scopes.length > 0 ? { prompt: prompt.address, scopes, covers: covers(ask.tool) } : undefined
  }

  /** Allows the ask of `prompt` and keeps its rule at `scope`. */
  async keep(prompt: string, scope: ApproveScope): Promise<void> {
    const out = await this.host.client.answerPrompt(prompt, ALWAYS + scope).catch((e) => {
      throw toServerError(e)
    })
    if (!out.won) throw new ServerError("not_found", "nothing waits for this answer")
  }
}
