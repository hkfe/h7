// What Claude waits on. For now a card only says what is asked: it is
// answered in the terminal window (part 3 answers it here).

import type { Question, ToolView } from "../protocol"

interface Asked {
  requestId: string
  /** The subagent that asks; none for the main chat. */
  agentId?: string
  /** The tool call it is about: its row says it waits. */
  toolUseId?: string
  /** The server cut what is asked to send it: the card says so. */
  cut?: boolean
  /** When it came; none for one that was in the transcript already. */
  at?: number
}

export type Card =
  | (Asked & { kind: "approval"; tool: string; input: unknown; view?: ToolView })
  | (Asked & { kind: "question"; questions: Question[] })
