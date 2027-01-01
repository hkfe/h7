// What the server asks and says apart from the threads' logs: the prompts
// for a person (Prompt nodes), its notices (Notice nodes), and what this
// client could not read or is waiting for.

import { type AnswerResult, answerPrompt, type ClientWarning, H7Error, packOf, type ReplicaNode, serverText } from "@h7/client"

import { packPick } from "../../view/pack"
import type { Host } from "./host"
import type { AskedHere } from "./intents"
import { noticePiece, promptPiece, threadOf } from "./model"

export const WAITING_UI = "h7:waiting"

export class Prompts {
  /** The prompts shown and still open, and the notices shown. */
  private readonly prompts = new Set<string>()
  private readonly notices = new Set<string>()
  /** The catalog warnings shown, by notice id: each once. */
  private readonly catalogWarnings = new Set<string>()
  /** The asks that came to this window (an intent), with what each answer is sent as. */
  private readonly asks = new Map<string, { ids: readonly string[]; ended?: () => void }>()
  /** The folder settings to ask about, whose Prompt is not in the tree yet. */
  private readonly packs = new Set<string>()
  /** The waiting count last shown; 0 when none is. */
  private waitingShown = 0

  constructor(private readonly host: Host) {}

  /** A plugin asks this window: its question shows here, whatever thread it is of. */
  asked(address: string, { title, answers, preview }: AskedHere, ended?: () => void): void {
    this.over(address)
    this.asks.set(address, { ids: answers.map(({ id }) => id), ...(ended ? { ended } : {}) })
    this.prompts.add(address)
    const options = answers.map(({ label, group }) => ({ label, ...(group === undefined ? {} : { group }) }))
    this.host.ui({ type: "ui", ui_id: address, piece: { kind: "pick", title, options, ...(preview ? { preview } : {}) } })
  }

  /** The question at `address` is over here. */
  private over(address: string): void {
    this.packs.delete(address)
    const ask = this.asks.get(address)
    this.asks.delete(address)
    ask?.ended?.()
  }

  /** The id that answer `value` of an ask is sent as. */
  idOf(address: string, value: number): string | undefined {
    return this.asks.get(address)?.ids[value]
  }

  /** The server asks which of a folder's settings to take: once the Prompt that lists them is in the tree. */
  pack(address: string, does: "open" | "close"): void {
    if (does === "close") return this.removed(address)
    if (this.asks.has(address)) return
    const node = this.host.replicaOf(address)?.node(address)
    const pack = packOf(node)
    // Its parts may come one by one: without `choices` every value would read as refused.
    const whole = pack && pack.groups.length > 0 && Array.isArray(node?.props.get("choices")) && node?.props.get("status") !== undefined
    if (!whole) return void this.packs.add(address)
    this.packs.delete(address)
    if (pack.waiting) this.asked(address, packPick(pack))
  }

  /** A node is gone: its prompt closes, and its notice goes: it was cleared, or what it was about is over. */
  removed(address: string): void {
    this.over(address)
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
    const answer = this.idOf(address, value) ?? (Array.isArray(choices) ? choices[value] : undefined)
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
    this.over(address)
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
    if (this.packs.has(node.address)) this.pack(node.address, "open")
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
      this.over(node.address)
      this.host.ui({ type: "ui", ui_id: node.address, piece: { kind: "answered", ui_id: node.address }, ...(thread ? { session_id: thread } : {}) })
    }
  }

  /** A notice shows once, on the first change that has its message: the App keeps notices in the transcript. */
  noticeChanged(node: ReplicaNode): void {
    if (this.notices.has(node.address) || !node.props.get("message")) return
    this.notices.add(node.address)
    const thread = threadOf(node.address)
    this.host.ui({ type: "ui", ui_id: node.address, piece: noticePiece(node), ...(thread ? { session_id: thread } : {}) })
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
