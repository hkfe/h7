import { expect, test } from "bun:test"

import { create } from "@bufbuild/protobuf"
import { atSource, atWord, type ContextCalls, ContextComposer, type ContextSource, findSource, sourceKey } from "@h7/client"
import { ContextSourceSchema } from "@h7/client/pb/h7/svc/context_pb"
import type { AskChoice } from "@h7/client/pb/h7/svc/intents_pb"

const src = (plugin: string, name: string): ContextSource => create(ContextSourceSchema, { id: `${plugin}.${name}`, plugin, name, doc: `${name} of ${plugin}`, kinds: ["text"] })

const TICKETS = src("jira", "tickets")
const DIFF = src("git", "diff")
const BRANCH = src("git", "branch")

test("the @ word is the one the cursor ends", () => {
  expect(atWord("@tic")).toBe("tic")
  expect(atWord("see @tickets:lo")).toBe("tickets:lo")
  expect(atWord("see @")).toBe("")
  expect(atWord("mail a@b")).toBeUndefined()
  expect(atWord("@tickets:lo now")).toBeUndefined()
})

test("@ completes the sources whose key starts with what is typed, in the server's order", () => {
  const at = atSource("@", [TICKETS, DIFF, BRANCH])
  expect(at?.kind === "sources" ? at.rows.map((r) => r.put) : []).toEqual(["@tickets:", "@diff:", "@branch:"])
  const d = atSource("look at @D", [TICKETS, DIFF, BRANCH])
  expect(d?.kind === "sources" ? d.rows.map((r) => r.key) : []).toEqual(["diff"])
  expect(atSource("@zz", [TICKETS, DIFF])).toBeUndefined()
  expect(atSource("@tic", [])).toBeUndefined()
})

test("a name two plugins give is typed by its id", () => {
  const other = src("linear", "tickets")
  const all = [TICKETS, other, DIFF]
  expect(sourceKey(TICKETS, all)).toBe("jira.tickets")
  expect(sourceKey(DIFF, all)).toBe("diff")
  expect(findSource("tickets", all)).toBeUndefined()
  expect(findSource("linear.tickets", all)).toBe(other)
  const at = atSource("@ti", all)
  expect(at).toBeUndefined()
  const j = atSource("@j", all)
  expect(j?.kind === "sources" ? j.rows.map((r) => r.put) : []).toEqual(["@jira.tickets:"])
})

test("a colon after a source searches it; after anything else the word stays a file", () => {
  const at = atSource("@tickets:login page", [TICKETS])
  expect(at).toBeUndefined()
  const s = atSource("fix @tickets:login", [TICKETS])
  expect(s?.kind === "search" ? [s.source.id, s.query, s.typed] : []).toEqual(["jira.tickets", "login", "tickets:login"])
  const empty = atSource("@tickets:", [TICKETS])
  expect(empty?.kind === "search" ? empty.query : undefined).toBe("")
  expect(atSource("@C:/notes.txt", [TICKETS])).toBeUndefined()
})

/** Calls that answer when the test says: each search waits for `answer`. */
function held() {
  const waiting: { query: string; answer: (c: AskChoice[]) => void }[] = []
  const calls: ContextCalls = {
    sources: async () => [TICKETS],
    search: (_t, _s, query) => new Promise((answer) => waiting.push({ query, answer })),
    attach: async () => "1",
  }
  return { calls, waiting }
}

test("an answer that comes after a newer search is dropped", async () => {
  const { calls, waiting } = held()
  let changes = 0
  const compose = new ContextComposer(calls, "t", () => changes++)
  await compose.load()
  changes = 0
  const first = compose.at("@tickets:l")
  const second = compose.at("@tickets:lo")
  if (first?.kind !== "search" || second?.kind !== "search") throw new Error("not a search")
  const a = compose.search(first)
  const b = compose.search(second)
  expect(compose.results(second)).toEqual({ kind: "waiting" })
  waiting[1]!.answer([{ id: "T-12", label: "Login fails", keywords: [] } as unknown as AskChoice])
  await b
  waiting[0]!.answer([])
  await a
  // The older answer did not take the newer one's place, and drew nothing.
  const now = compose.results(second)
  expect(now?.kind === "found" ? now.choices.map((c) => c.id) : []).toEqual(["T-12"])
  expect(compose.results(first)).toBeUndefined()
  expect(changes).toBe(1)
})
