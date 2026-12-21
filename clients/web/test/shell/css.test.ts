// jsdom computes no colours, so the connection dot is checked as text:
// the ok/err colours belong only to rules keyed on the status, and no
// selector is written twice (a duplicate rule once turned the dot red in
// every state).

import { readFileSync } from "node:fs"
import { join } from "node:path"

import { expect, it } from "vitest"

const css = readFileSync(join(import.meta.dirname, "..", "..", "src", "shell", "shell.css"), "utf8")

function rules(text: string): { selector: string; body: string }[] {
  const out: { selector: string; body: string }[] = []
  const flat = text.replace(/\/\*[\s\S]*?\*\//g, "")
  // Innermost blocks only, so an @media header is never taken for a selector.
  for (const m of flat.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    out.push({ selector: m[1]!.trim().replace(/\s+/g, " "), body: m[2]! })
  }
  return out
}

it("uses the ok and err colours only under a [data-status=] selector", () => {
  const bad = rules(css)
    .filter((r) => /var\(--h7-(ok|err)\)/.test(r.body))
    .flatMap((r) => r.selector.split(","))
    .map((s) => s.trim())
    .filter((s) => !s.includes("[data-status="))
  expect(bad).toEqual([])
})

it("gives the dot its colour for each status", () => {
  const colour = (status: string) =>
    rules(css).find((r) => r.selector.split(",").some((s) => s.trim() === `.shell-conn[data-status="${status}"] .shell-dot`))
      ?.body.match(/background:\s*var\(--h7-(\w+)\)/)?.[1]
  expect(colour("open")).toBe("ok")
  expect(colour("lost")).toBe("err")
  expect(colour("denied")).toBe("err")
})

/** The top level and each @media block, as separate texts. */
function scopes(text: string): string[] {
  const flat = text.replace(/\/\*[\s\S]*?\*\//g, "")
  const out: string[] = []
  let top = ""
  let at = 0
  for (const m of flat.matchAll(/@media[^{]*\{/g)) {
    top += flat.slice(at, m.index)
    let depth = 1
    let j = m.index + m[0].length
    for (; j < flat.length && depth > 0; j++) depth += flat[j] === "{" ? 1 : flat[j] === "}" ? -1 : 0
    out.push(flat.slice(m.index + m[0].length, j - 1))
    at = j
  }
  return [top + flat.slice(at), ...out]
}

it("writes no selector twice in the same scope", () => {
  const twice = scopes(css).flatMap((scope) => {
    const seen = new Map<string, number>()
    for (const r of rules(scope)) seen.set(r.selector, (seen.get(r.selector) ?? 0) + 1)
    return [...seen].filter(([, n]) => n > 1).map(([k]) => k)
  })
  expect(twice).toEqual([])
})

it("draws the connection's reason in t2 (t3 is under 4.5:1 on the surface)", () => {
  const body = rules(css).find((r) => r.selector === ".shell-conn-detail")?.body
  expect(body).toMatch(/color:\s*var\(--h7-t2\)/)
})

it("shows the header's connection only on narrow windows", () => {
  const [top, ...media] = scopes(css)
  expect(rules(top!).find((r) => r.selector === ".shell-conn-head")?.body).toMatch(/display:\s*none/)
  expect(media.some((m) => rules(m).find((r) => r.selector === ".shell-conn-head")?.body.match(/display:\s*flex/))).toBe(true)
})
