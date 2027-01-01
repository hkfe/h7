import type { SessionInfo } from "../model"

/** The chat a thread goes on with, when the server made it of a chat Claude Code stored (`history.open`): the thread's id has it. */
export const storedChatOf = (address: string): string | undefined => /\/thread\/cli-[^-/]+-([^/]+)$/.exec(address)?.[1]

/** Why nothing is sent to a chat made outside H7. */
export const READ_ONLY = "This chat was made outside H7 and can only be read here: h7-server could not open it as a thread. Go on in Claude Code, or start a new thread"

/** Whether it is a chat made outside H7, open to be read: H7 names its own by address. */
export const isStored = ({ session_id, chat_id }: SessionInfo) => session_id === chat_id && !session_id.startsWith("h7://")
