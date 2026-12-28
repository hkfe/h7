import type { SessionInfo } from "../protocol"

/** Why nothing is sent to a chat made outside H7. */
export const READ_ONLY = "This chat was made outside H7 and can only be read here for now. Go on in Claude Code, or start a new thread"

/** Whether it is a chat made outside H7, open to be read: H7 0.6 names its own by address, and 0.5 gives a thread an id of its own. */
export const isStored = ({ session_id, chat_id }: SessionInfo) => session_id === chat_id && !session_id.startsWith("h7://")
