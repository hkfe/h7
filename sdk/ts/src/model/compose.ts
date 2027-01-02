// `@` sources in the composer (plugin API v3 23.3). `@tic` completes to the
// sources context.sources lists, `@tickets:login` searches that source with
// context.search, and a pick fetches the item with context.fetch and
// attaches it as a chip through thread.attach_context. The server owns the
// sources, the results and all wording: this file only reads what is typed,
// and keeps a late answer from showing over a newer one. Every client
// completes `@` the same way through it.

import { asH7, type H7Error } from "../errors.js"
import type { ContextSource } from "../gen/pb/h7/svc/context_pb.js"
import type { AskChoice } from "../gen/pb/h7/svc/intents_pb.js"

/** The calls `@` needs; client/context.ts makes them over a transport. */
export interface ContextCalls {
  /** context.sources for the thread. */
  sources(thread: string): Promise<readonly ContextSource[]>
  /** context.search of one source, by its id. */
  search(thread: string, source: string, query: string): Promise<readonly AskChoice[]>
  /** context.fetch of one item, then thread.attach_context with it. Resolves to the chip's id. */
  attach(thread: string, source: string, id: string): Promise<string>
}

/** A source `@` completes to. */
export interface SourceRow {
  /** What it is typed as: its name, or its id when another plugin gives the same name. */
  readonly key: string
  /** What a pick puts in place of the `@` word: `@tickets:`. */
  readonly put: string
  readonly source: ContextSource
}

/** What the `@` word at the cursor means. */
export type AtSource =
  /** `@tic`: the sources whose key starts with what is typed, in the server's order. */
  | { readonly kind: "sources"; readonly typed: string; readonly rows: readonly SourceRow[] }
  /** `@tickets:login`: a search of that source for what follows the colon. */
  | { readonly kind: "search"; readonly typed: string; readonly source: ContextSource; readonly query: string }

/** What a search gave: its choices, or the server's error. */
export type SearchState =
  | { readonly kind: "waiting" }
  | { readonly kind: "found"; readonly choices: readonly AskChoice[] }
  | { readonly kind: "failed"; readonly error: H7Error }

/** The `@` word that ends `before`, without its `@`; undefined when the cursor is not in one. */
export function atWord(before: string): string | undefined {
  const m = /(?:^|\s)@([^\s"]*)$/.exec(before)
  return m ? m[1] : undefined
}

/** How `source` is typed: its name, or its id when another source has the same name. */
export function sourceKey(source: ContextSource, all: readonly ContextSource[]): string {
  return all.some((s) => s !== source && s.name === source.name) ? source.id : source.name
}

/** The source `key` names: by id, or by name when only one source has it (as the server resolves it). */
export function findSource(key: string, all: readonly ContextSource[]): ContextSource | undefined {
  const byId = all.find((s) => s.id === key)
  if (byId) return byId
  const named = all.filter((s) => s.name === key)
  return named.length === 1 ? named[0] : undefined
}

/**
 * What the `@` word ending `before` completes to. Undefined when there is
 * none, when no source matches it, or when the part before a colon names
 * no source (a file such as `@C:/notes.txt` stays a file).
 */
export function atSource(before: string, sources: readonly ContextSource[]): AtSource | undefined {
  const typed = atWord(before)
  if (typed === undefined || sources.length === 0) return undefined
  const colon = typed.indexOf(":")
  if (colon >= 0) {
    const source = findSource(typed.slice(0, colon), sources)
    return source ? { kind: "search", typed, source, query: typed.slice(colon + 1) } : undefined
  }
  const lower = typed.toLowerCase()
  const rows = sources
    .map((source): SourceRow => {
      const key = sourceKey(source, sources)
      return { key, put: `@${key}:`, source }
    })
    .filter((r) => r.key.toLowerCase().startsWith(lower))
  return rows.length > 0 ? { kind: "sources", typed, rows } : undefined
}

const searchKey = (source: string, query: string) => `${source}\n${query}`

/**
 * `@` for one thread: the sources it last read, and the newest search.
 * `changed` runs when an answer comes that the client should draw.
 */
export class ContextComposer {
  private list: readonly ContextSource[] = []
  private loads = 0
  private current: { key: string; state: SearchState } | undefined

  constructor(
    private readonly calls: ContextCalls,
    readonly thread: string,
    private readonly changed: () => void = () => {},
  ) {}

  /** The sources as last read; none before the first answer, or when they cannot be read. */
  get sources(): readonly ContextSource[] {
    return this.list
  }

  /**
   * Reads the sources again. A server without the context service, or one
   * that refuses, leaves none: `@` then completes files only.
   */
  async load(): Promise<readonly ContextSource[]> {
    const n = ++this.loads
    let got: readonly ContextSource[] = []
    try {
      got = await this.calls.sources(this.thread)
    } catch {
      got = []
    }
    // A later load's answer wins.
    if (n !== this.loads) return this.list
    this.list = got
    this.changed()
    return got
  }

  /** What the `@` word ending `before` completes to, from the sources as last read. */
  at(before: string): AtSource | undefined {
    return atSource(before, this.list)
  }

  /** What the search for `at` gave so far; undefined when it has not been asked. */
  results(at: Extract<AtSource, { kind: "search" }>): SearchState | undefined {
    const c = this.current
    return c && c.key === searchKey(at.source.id, at.query) ? c.state : undefined
  }

  /**
   * Searches for `at`, unless that search is the newest already. An answer
   * that comes after a newer search started is dropped.
   */
  async search(at: Extract<AtSource, { kind: "search" }>): Promise<SearchState> {
    const key = searchKey(at.source.id, at.query)
    if (this.current?.key === key) return this.current.state
    const mine = { key, state: { kind: "waiting" } as SearchState }
    this.current = mine
    try {
      mine.state = { kind: "found", choices: await this.calls.search(this.thread, at.source.id, at.query) }
    } catch (e) {
      mine.state = { kind: "failed", error: asH7(e) }
    }
    if (this.current === mine) this.changed()
    return mine.state
  }

  /** Fetches the picked item and attaches it as a chip. Resolves to the chip's id; rejects with the server's error. */
  async pick(source: ContextSource, choice: Pick<AskChoice, "id">): Promise<string> {
    return this.calls.attach(this.thread, source.id, choice.id)
  }
}
