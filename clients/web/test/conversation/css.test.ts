// jsdom lays nothing out, so the composer's action row is checked as text:
// on a narrow window (the shell's 720px layout goes down to phones, and
// 400% zoom) its key hint must give way, never push Send, Queue or Stop
// off-screen. At 320px the hint once did, and the page scrolled sideways.

import { readFileSync } from "node:fs"
import { join } from "node:path"

import { expect, it } from "vitest"

const css = readFileSync(join(import.meta.dirname, "..", "..", "src", "conversation", "conversation.css"), "utf8").replace(
  /\/\*[\s\S]*?\*\//g,
  "",
)

function rules(text: string): { selector: string; body: string }[] {
  return [...text.matchAll(/([^{}]+)\{([^{}]*)\}/g)].map((m) => ({ selector: m[1]!.trim().replace(/\s+/g, " "), body: m[2]! }))
}

/** The rule bodies for `selector` (one of a rule's comma-separated selectors), in `text`. */
function bodies(text: string, selector: string): string {
  return rules(text)
    .filter((r) => r.selector.split(",").some((s) => s.trim() === selector))
    .map((r) => r.body)
    .join(";")
}

/** The bodies of the `@media (max-width: Npx)` blocks with N at most `px`. */
function narrow(px: number): string[] {
  const out: string[] = []
  for (const m of css.matchAll(/@media\s*\(max-width:\s*(\d+)px\)\s*\{/g)) {
    if (Number(m[1]) > px) continue
    let depth = 1
    let j = m.index + m[0].length
    for (; j < css.length && depth > 0; j++) depth += css[j] === "{" ? 1 : css[j] === "}" ? -1 : 0
    out.push(css.slice(m.index + m[0].length, j - 1))
  }
  return out
}

const top = css.replace(/@media[^{]*\{(?:[^{}]*\{[^{}]*\})*[^{}]*\}/g, "")

it("lets the key hint shrink instead of widening the row", () => {
  const hint = bodies(top, ".conv-hint")
  expect(hint).toMatch(/min-width:\s*0/)
  expect(hint).toMatch(/overflow:\s*hidden/)
  expect(hint).toMatch(/text-overflow:\s*ellipsis/)
})

it("never shrinks the buttons", () => {
  for (const button of [".conv-attach", ".conv-stop", ".conv-send"]) {
    expect(bodies(top, button), button).toMatch(/flex-shrink:\s*0/)
  }
})

it("hides the key hint on phone widths and keeps the buttons at the right", () => {
  const blocks = narrow(480)
  expect(blocks.some((b) => /display:\s*none/.test(bodies(b, ".conv-hint")))).toBe(true)
  // The hint's margin-left: auto pushed them right; with it gone, the first of them does.
  for (const button of [".conv-hint + .conv-stop", ".conv-hint + .conv-send"]) {
    expect(blocks.some((b) => /margin-left:\s*auto/.test(bodies(b, button))), button).toBe(true)
  }
})
