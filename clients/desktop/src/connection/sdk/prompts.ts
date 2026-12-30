// What the server asks and says apart from the threads' logs: the prompts
// for a person (Prompt nodes), its notices (Notice nodes), and what this
// client could not read or is waiting for.

import { type AnswerResult, answerPrompt, type ClientWarning, H7Error, type ReplicaNode, serverText } from "@h7/client"

import type { Host } from "./host"
import { noticePiece, promptPiece, threadOf } from "./model"

export const WAITING_UI = "h7:waiting"

export class Prompts {
  /** The prompts shown and still open, and the notices shown. */
  private readonly prompts = new Set<string>()
  private readonly notices = new Set<string>()
  /** What the notices service has said, and what the limits have in the same words but the part's address, by notice id (see `isTwin`). */
  private readonly raised = new Set<string>()
  private readonly limits = new Map<string, string>()
  /** The catalog warnings shown, by notice id: each once. */
  private readonly catalogWarnings = new Set<string>()
  /** The asks that came to this window (an intent), with what each answer is sent as. */
  private readonly asks = new Map<string, readonly string[]>()
  /** The waiting count last shown; 0 when none is. */
  private waitingShown = 0

  constructor(private readonly host: Host) {}

  /** A plugin asks this window: its question shows here, whatever thread it is of. */
  asked(address: string, title: string, answers: readonly { id: string; label: string }[]): void {
    this.asks.set(address, answers.map(({ id }) => id))
    this.prompts.add(address)
    this.host.ui({ type: "ui", ui_id: address, piece: { kind: "pick", title, options: answers.map(({ label }) => ({ label })) } })
  }

  /** A node is gone: its prompt closes, and its notice goes: it was cleared, or what it was about is over. */
  removed(address: string): void {
    this.asks.delete(address)
    if (this.prompts.delete(address) || this.notices.delete(address)) this.host.ui({ type: "ui", ui_id: address, piece: { kind: "answered", ui_id: address } })
  }

  /** The server cleared a notice: it goes now, and stays known, as its node may outlive it (the notices service's log reaches the tree late). */
  cleared(address: string): void {
    this.notices.add(address)
    this.host.ui({ type: "ui", ui_id: address, piece: { kind: "answered", ui_id: address } })
  }

  /**
   * Answers a prompt this window drew; the first answer wins (spec 9.3) and
   * the server decides. The words are the server's: a lost answer or an error
   * shows them once, in this window whatever thread it shows, as the answer
   * was this window's. A prompt that is no longer open, or whose node or
   * choice is gone, closes with no words, as the server sent none.
   */
  async reply(address: string, value: number): Promise<object> {
    const replica = this.host.replicaOf(address)
    const choices = replica?.node(address)?.props.get("choices")
    const answer = this.asks.get(address)?.[value] ?? (Array.isArray(choices) ? choices[value] : undefined)
    let out: AnswerResult = { kind: "not_open", status: "" }
    if (replica && typeof answer === "string") {
      try {
        out = await answerPrompt(this.host.client, replica, address, answer)
      } catch (e) {
        // The core's no leaves it open for every client: it is asked again.
        if (!(e instanceof H7Error) || e.code === "h7/denied") throw e
        this.say(address, serverText(e), "error")
        return {}
      }
    }
    if (out.kind === "answered") return {}
    this.lost(address, out)
    return {}
  }

  /** Answers a prompt without choices with the words typed; it fails with the server's or the core's reason, and the prompt stays. */
  async replyText(address: string, text: string): Promise<void> {
    const replica = this.host.replicaOf(address)
    const out: AnswerResult = replica ? await answerPrompt(this.host.client, replica, address, text) : { kind: "not_open", status: "" }
    if (out.kind !== "answered") this.lost(address, out)
  }

  /** Lost or no longer open: the prompt is closed for every client. What the server says of it comes after, or it would go with the prompt. */
  private lost(address: string, out: Exclude<AnswerResult, { kind: "answered" }>): void {
    this.prompts.delete(address)
    const thread = threadOf(address)
    this.host.ui({ type: "ui", ui_id: address, piece: { kind: "answered", ui_id: address }, ...(thread ? { session_id: thread } : {}) })
    if (out.kind === "lost") this.say(address, serverText(out), "warn")
  }

  /** The server's words as a notice in this window, with no thread: nothing when it sent none. */
  private say(ui_id: string, text: string, level: "warn" | "error"): void {
    if (text) this.host.ui({ type: "ui", ui_id, piece: { kind: "notice", text, level } })
  }

  /**
   * Something in the catalog this client does not know (design section 4):
   * an Option kind, a choice, a node type the schema this client was built
   * with does not have (a newer server), or an entry it cannot read. A
   * notice, once per warning for the window's life.
   */
  catalogWarned(w: ClientWarning): void {
    const ui_id = `h7:catalog:${w.kind}:${w.address ?? ""}:${w.detail}`
    // A full resync raises the same warnings again: the window still shows each once.
    if (this.catalogWarnings.has(ui_id)) return
    this.catalogWarnings.add(ui_id)
    const what = w.kind === "unknown_option_kind" ? "an option kind" : w.kind === "unknown_choice" ? "a choice" : w.kind === "unknown_node" ? "a node type" : "an entry"
    this.host.ui({ type: "ui", ui_id, piece: { kind: "notice", text: `the server sent ${what} this window does not know (${w.detail}${w.address ? ` at ${w.address}` : ""})`, level: "warn" } })
  }

  /**
   * A prompt shows once, when it is open and has its choices: the App
   * takes a second pick with the same ui_id as a replay, so a pick shown
   * before its choices came would stay empty. One the server gave no
   * choices is answered in words, and is a pick of none; a thread's is its
   * card, from the thread's log.
   */
  promptChanged(node: ReplicaNode): void {
    const piece = promptPiece(node)
    const thread = threadOf(node.address)
    if (piece) {
      // An ask has a form: only the window it went to shows it (contract spec 5.4), through its intent.
      if ((node.props.get("form") ?? undefined) !== undefined) return
      const words = !thread && node.props.get("status") === "open" && Array.isArray(node.props.get("choices")) && piece.title !== ""
      if (this.prompts.has(node.address) || (piece.options.length === 0 && !words)) return
      this.prompts.add(node.address)
      this.host.ui({ type: "ui", ui_id: node.address, piece, ...(thread ? { session_id: thread } : {}) })
    } else if (this.prompts.delete(node.address)) {
      this.host.ui({ type: "ui", ui_id: node.address, piece: { kind: "answered", ui_id: node.address }, ...(thread ? { session_id: thread } : {}) })
    }
  }

  /** A notice shows once, on the first change that has its message: the App keeps notices in the transcript. */
  noticeChanged(node: ReplicaNode): void {
    if (this.notices.has(node.address) || !node.props.get("message")) return
    this.notices.add(node.address)
    if (this.isTwin(node)) return
    const thread = threadOf(node.address)
    this.host.ui({ type: "ui", ui_id: node.address, piece: noticePiece(node), ...(thread ? { session_id: thread } : {}) })
  }

  /**
   * The server keeps what one of its parts raises twice: with the notices
   * service, which can clear it, and in its limits, after the part's address.
   * Whichever comes first, only the service's stays.
   */
  private isTwin(node: ReplicaNode): boolean {
    const [code, message] = [String(node.props.get("code") ?? ""), String(node.props.get("message"))]
    if (code === "" || threadOf(node.address)) return false
    const cleared = node.address.includes("/svc/notices/")
    const key = (message: string) => `${code} ${message}`
    if (cleared) {
      this.raised.add(key(message))
      for (const [address, twin] of this.limits) {
        if (!twin.startsWith(`${code} h7://`) || !twin.endsWith(`: ${message}`)) continue
        this.limits.delete(address)
        this.host.ui({ type: "ui", ui_id: address, piece: { kind: "answered", ui_id: address } })
      }
      return false
    }
    const bare = /^h7:\/\/\S+: ([\s\S]*)$/.exec(message)?.[1]
    if (bare === undefined) return false
    if (this.raised.has(key(bare))) return true
    this.limits.set(node.address, key(message))
    return false
  }

  /**
   * Spec 10.1 "3 waiting". The App adds each notice to the transcript, so
   * a notice goes only when the count rises past the one shown (never on a
   * fall), and an `answered` piece closes it at 0.
   */
  waitingChanged(n: number): void {
    if (n > this.waitingShown) {
      this.waitingShown = n
      this.host.ui({ type: "ui", ui_id: WAITING_UI, piece: { kind: "notice", text: `${n} waiting (a rate limit or a busy server; nothing was refused)`, level: "info" } })
    } else if (n === 0 && this.waitingShown > 0) {
      this.waitingShown = 0
      this.host.ui({ type: "ui", ui_id: WAITING_UI, piece: { kind: "answered", ui_id: WAITING_UI } })
    }
  }
}
