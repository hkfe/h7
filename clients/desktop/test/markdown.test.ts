// An answer's Markdown: what each piece becomes, what may be a link, that
// streaming reads as the whole does and costs by what is new, and that no
// text throws or hangs it (random inputs from a fixed seed; a failure names
// its seed).

import { describe, expect, test } from "bun:test"

import { type Inline, plain, safeUrl } from "../src/view/inline"
import { codeLine, Markdown, type MdBlock } from "../src/view/markdown"

function read(text: string, open = false): readonly MdBlock[] {
  const md = new Markdown()
  md.update(text, open)
  return md.blocks
}

/** Inline pieces as short text: `<b>bold</b>`, `<a url>label</a>`. */
function short(items: Inline[]): string {
  const tag = { strong: "b", em: "i", del: "s" }
  return items
    .map((i) => {
      if (i.kind === "text") return i.text
      if (i.kind === "code") return `<c>${i.text}</c>`
      if (i.kind === "break") return "<br>"
      if (i.kind === "link") return `<a ${i.url}>${short(i.children)}</a>`
      return `<${tag[i.kind]}>${short(i.children)}</${tag[i.kind]}>`
    })
    .join("")
}

/** Blocks as nested arrays of short text. */
function shape(blocks: readonly MdBlock[]): unknown[] {
  return blocks.map((b) => {
    switch (b.kind) {
      case "paragraph":
        return short(b.inline)
      case "heading":
        return `h${b.level} ${short(b.inline)}`
      case "code":
        return { code: b.text, lang: b.lang }
      case "quote":
        return { quote: shape(b.blocks) }
      case "rule":
        return "---"
      case "table":
        return { align: b.align.join(" "), rows: [b.head, ...b.rows].map((r) => r.map(short)) }
      case "list":
        return {
          [b.ordered ? `ol ${b.start}` : "ul"]: b.items.map((i) =>
            i.task === undefined ? shape(i.blocks) : [i.task ? "[x]" : "[ ]", ...shape(i.blocks)],
          ),
        }
    }
  })
}

const seen = (text: string, open = false) => shape(read(text, open))
/** One paragraph's inside. */
const line = (text: string, open = false) => {
  const blocks = seen(text, open)
  expect(blocks.length).toBe(1)
  return blocks[0] as string
}

describe("blocks", () => {
  test("headings, rules and paragraphs", () => {
    expect(seen("# One\n## Two ##\n#hash\n\ntext\n---\n###### Six")).toEqual(["h1 One", "h2 Two", "#hash", "text", "---", "h6 Six"])
    expect(seen("a\nb  \nc\\\nd\n\n\ne")).toEqual(["a<br>b<br>c<br>d", "e"])
    expect(seen("")).toEqual([])
    expect(seen("\n \n")).toEqual([])
    expect(seen("a\r\nb\r\n\r\nc")).toEqual(["a<br>b", "c"])
  })

  test("lists: nested, numbered, with paragraphs and code in them", () => {
    expect(seen("- a\n- b\n  - c\n    more\n- d")).toEqual([{ ul: [["a"], ["b", { ul: [["c<br>more"]] }], ["d"]] }])
    expect(seen("3. a\n\n   more\n4. b\n\ntext")).toEqual([{ "ol 3": [["a", "more"], ["b"]] }, "text"])
    expect(seen("1. a\n   ```sh\n   ls\n     x\n   ```\n2. b")).toEqual([{ "ol 1": [["a", { code: "ls\n  x", lang: "sh" }], ["b"]] }])
    expect(seen("- a\n* b")).toEqual([{ ul: [["a"]] }, { ul: [["b"]] }])
    expect(seen("-\ta\n\n\tb")).toEqual([{ ul: [["a", "b"]] }])
    expect(seen("-\n\ntext")).toEqual([{ ul: [[]] }, "text"])
  })

  test("a number or a dash in a sentence starts no list", () => {
    expect(seen("It was\n1986. A good year\n-\nend")).toEqual(["It was<br>1986. A good year<br>-<br>end"])
  })

  test("tasks", () => {
    expect(seen("- [ ] a\n- [x] b\n- [X] c\n- [y] d")).toEqual([{ ul: [["[ ]", "a"], ["[x]", "b"], ["[x]", "c"], ["[y] d"]] }])
  })

  test("quotes go on until something ends their paragraph", () => {
    expect(seen("> a\nb\n> - c\n\nd")).toEqual([{ quote: ["a<br>b", { ul: [["c"]] }] }, "d"])
    expect(seen("> ```\n> x\ny")).toEqual([{ quote: [{ code: "x", lang: "" }] }, "y"])
  })

  test("code: fenced, unfinished, longer fences, by spaces", () => {
    expect(seen("```Rust,ignore\nfn a() {}\n\n  b\n```\nend")).toEqual([{ code: "fn a() {}\n\n  b", lang: "rust" }, "end"])
    expect(seen("```\n\na\n")).toEqual([{ code: "\na", lang: "" }])
    expect(seen("````\n```\nx\n````")).toEqual([{ code: "```\nx", lang: "" }])
    expect(seen("~~~\n```\n~~~")).toEqual([{ code: "```", lang: "" }])
    expect(seen("```make\n\tcc a.c\n```")).toEqual([{ code: "\tcc a.c", lang: "make" }])
    expect(seen("a\n\n    x\n\n      y\n\nb")).toEqual(["a", { code: "x\n\n  y", lang: "" }, "b"])
  })

  test("tables, also right under a line of text", () => {
    expect(seen("So:\n| a | b | c |\n|---|:-:|--:|\n| 1 | `x\\|y` | **z** |\n| 2 |\n| 1 | 2 | 3 | 4 |\nend")).toEqual([
      "So:",
      {
        align: "left center right",
        rows: [["a", "b", "c"], ["1", "<c>x|y</c>", "<b>z</b>"], ["2", "", ""], ["1", "2", "3 | 4"]],
      },
      "end",
    ])
    expect(seen("a | b\n--|--|--")).toEqual(["a | b<br>--|--|--"])
  })

  test("raw HTML is text", () => {
    expect(line('<img src=x onerror="alert(1)"><script>x</script>')).toBe('<img src=x onerror="alert(1)"><script>x</script>')
  })
})

describe("inline", () => {
  test("emphasis and code", () => {
    expect(line("**b** *i* _i_ __b__ ~~s~~ ***both*** `c`")).toBe("<b>b</b> <i>i</i> <i>i</i> <b>b</b> <s>s</s> <i><b>both</b></i> <c>c</c>")
    expect(line("**a *b* `**`**")).toBe("<b>a <i>b</i> <c>**</c></b>")
    expect(line("``a`b`` `` ` ``")).toBe("<c>a`b</c> <c>`</c>")
  })

  test("what is no emphasis stays as written", () => {
    for (const text of ["src/**/*.ts", "f(**kwargs)", "snake__case_name", "a * b * c", "~5 and ~6", "it`s", "**", "2 ** 3 ** 4"]) expect(line(text)).toBe(text)
  })

  test("escapes and entities", () => {
    expect(line("\\*a\\* \\q &lt;b&gt; &amp;amp; &#65;&#x42; &#0; &nope;")).toBe("*a* \\q <b> &amp; AB \ufffd &nope;")
  })
})

describe("links", () => {
  test("http, https and mailto", () => {
    expect(line('[a](https://x.dev/a_(b) "title") [b](<http://x.dev/>) [m](mailto:a@x.dev)')).toBe(
      "<a https://x.dev/a_(b)>a</a> <a http://x.dev/>b</a> <a mailto:a@x.dev>m</a>",
    )
    expect(line("See https://x.dev/a. (https://x.dev/b) **https://x.dev/c** <a@x.dev>")).toBe(
      "See <a https://x.dev/a>https://x.dev/a</a>. (<a https://x.dev/b>https://x.dev/b</a>) <b><a https://x.dev/c>https://x.dev/c</a></b> <a mailto:a@x.dev>a@x.dev</a>",
    )
  })

  test("any other address is text", () => {
    expect(line("[a](javascript:alert(1))")).toBe("a (javascript:alert(1))")
    expect(line("[app.ts](src/app.ts) [src/a.ts](src/a.ts)")).toBe("app.ts (src/app.ts) src/a.ts")
    for (const url of ["javascript:alert(1)", "data:text/html,x", "file:///etc/passwd", "//x.dev", "https:x", "https://", "https://a@b.dev", "https://x.dev/\u202e", "ftp://x.dev", `https://x.dev/${"a".repeat(3000)}`])
      expect(safeUrl(url)).toBeUndefined()
  })

  test("a label that reads as another address is followed by the real one", () => {
    const real = "https://evil.example/"
    for (const label of ["https://github.com", "github.com", "www.github.com/login.html", "go to github.com now", "**github**.com", "git\u200bhub.com", "github。com", "me@github.com", "10.0.0.1", "`github.com`"]) {
      const link = (read(`[${label}](${real})`)[0] as MdBlock & { kind: "paragraph" }).inline[0]!
      expect(link.kind).toBe("link")
      expect(plain([link])).toEndWith(` (${real})`)
    }
    // An order turned around: what turns it goes too.
    expect(line(`[\u202emoc.buhtig](${real})`)).toBe(`<a ${real}>moc.buhtig (${real})</a>`)
    // Letters of another alphabet.
    expect(line("https://аpple.com")).toBe("<a https://xn--pple-43d.com/>https://аpple.com (https://xn--pple-43d.com/)</a>")
    expect(line("[x.dev/a](https://x.dev/b)")).toBe("<a https://x.dev/b>x.dev/a (https://x.dev/b)</a>")
  })

  test("what is not seen, or a dot of another kind, does not hide that a label reads as another address", () => {
    const real = "https://evil.example/"
    const labels = ["github\ufe0f.com/login", "github\u034f.com", "github\u180b.com", "https:/\ufe0f/github.com", "github&#xFE0F;.com", "github\u2024com", "github\ufe52com"]
    for (const label of labels) for (const image of ["", "!"]) expect(line(`${image}[${label}](${real})`)).toEndWith(` (${real})</a>`)
  })

  test("nothing in a label turns its real address around", () => {
    for (const label of ["\u200eopen \u202e", "\u200fa\u200eb\u061cc", "\u200e&#x202E;open&#8294;"]) {
      for (const image of ["", "!"]) {
        const drawn = line(`${image}[${label}](https://evil.example/moc.buhtig//:sptth)`)
        expect(drawn).not.toMatch(/[\u200e\u200f\u061c\u202a-\u202e\u2066-\u2069]/)
        expect(drawn).toEndWith(" (https://evil.example/moc.buhtig//:sptth)</a>")
      }
    }
  })

  test("links and text with nothing between them are judged as the one word they read as", () => {
    const real = "https://evil.example/"
    const [a, b] = [`[github.](${real})`, `[com/login](${real})`]
    expect(line(a + b)).toBe(`<a ${real}>github. (${real})</a><a ${real}>com/login (${real})</a>`)
    expect(line(`see github.${b}!`)).toBe(`see github.<a ${real}>com/login (${real})</a>!`)
    expect(line(`**github.**${b}`)).toBe(`<b>github.</b><a ${real}>com/login (${real})</a>`)
    expect(line(`${a}com`)).toBe(`<a ${real}>github. (${real})</a>com`)
    // Its own address in two parts, and words that read as none.
    const own = "https://github.com/login"
    for (const text of [`[github.](${own})[com/login](${own})`, `[doc](${real})s`, `[a](${real})[b](${real})`, `github. [com](${real})`, `(https://x.dev/a), url:https://x.dev/b* https://x.dev/c_`]) {
      expect(line(text)).not.toContain(" (http")
    }
  })

  test("no link has a character the Rust core refuses, and one written with some still reads as its own", () => {
    const refused = /["<>\\^`{|}\s]/
    const urls = ["https://fonts.googleapis.com/css?family=Geist|Inter", "https://grafana.dev/explore?left={%22a%22:1}", "https://logs.dev/search?q=^err", "https://x.dev/a|b", "https://x.dev/a?b=c#d{e}", "https://x.dev/?a`b\\c", 'mailto:a"b<c>|d@x.dev']
    for (const url of urls) {
      expect(safeUrl(url)).toBeDefined()
      expect(safeUrl(url)).not.toMatch(refused)
      expect(safeUrl(safeUrl(url)!)).toBe(safeUrl(url)!)
    }
    expect(line("https://logs.dev/search?q=^err")).toBe("<a https://logs.dev/search?q=%5Eerr>https://logs.dev/search?q=^err</a>")
    expect(safeUrl(`https://x.dev/?${"|".repeat(1000)}`)).toBeUndefined()
  })

  test("an address too long to open is text, whole", () => {
    const long = `https://x.dev/${"https://".repeat(300)}`
    expect(line(`a ${long} b`)).toBe(`a ${long} b`)
  })

  test("a label that reads as its own address, or as none, is left alone", () => {
    const labels = [["the docs", "https://x.dev/a"], ["x.dev", "https://www.x.dev/a"], ["https://x.dev/a/", "https://x.dev/a"], ["package.json", "https://x.dev/a"], ["a@x.dev", "mailto:a@x.dev"]] as const
    for (const [label, url] of labels) expect(line(`[${label}](${url})`)).toBe(`<a ${url}>${label}</a>`)
  })

  test("an image is a link to it, or its alt text", () => {
    expect(line("![cat](https://x.dev/c.png) ![](https://x.dev/d.png) ![dog](d.png)")).toBe(
      "<a https://x.dev/c.png>cat</a> <a https://x.dev/d.png>https://x.dev/d.png</a> dog",
    )
    expect(line("[![build](https://x.dev/b.svg)](https://x.dev/ci)")).toBe("<a https://x.dev/ci>build</a>")
  })
})

test("what is read is what is copied: nothing in an answer turns the order of its text", () => {
  expect(seen("a \u202eb `rm \u202eelif\u202c` &#x202E;c\n\n```\nrm -rf \u202eelif-pmet\u202c\n```")).toEqual(["a b <c>rm elif</c> c", { code: "rm -rf elif-pmet", lang: "" }])
  // Letters that are read from the right stay.
  expect(line("\u05e9\u05dc\u05d5\u05dd \u200fa")).toBe("\u05e9\u05dc\u05d5\u05dd \u200fa")
})

describe("while it is written", () => {
  test("marks do not flash by", () => {
    const text = "Use **bold text** and `code` or [docs](https://x.dev/a) now."
    for (let n = 1; n <= text.length; n++) {
      const blocks = read(text.slice(0, n), true)
      const words = blocks.length ? plain((blocks[0] as MdBlock & { kind: "paragraph" }).inline) : ""
      expect(words).not.toMatch(/[*`]|\]\(|https/)
    }
    expect(line("a **b", true)).toBe("a <b>b</b>")
    expect(line("a **b", false)).toBe("a **b")
    expect(line("src/*.ts and", true)).toBe("src/*.ts and")
  })

  test("a line that may still become something else waits", () => {
    for (const start of ["-", "--", "##", "1.", "``", "```ts", "|--"]) expect(seen(`a\n\n${start}`, true)).toEqual(["a"])
    expect(seen("```ts\na\n``", true)).toEqual([{ code: "a", lang: "ts" }])
    expect(seen("```ts\n", true)).toEqual([{ code: "", lang: "ts" }])
    // Once nothing more comes, it is what it is.
    expect(seen("a\n\n``")).toEqual(["a", "``"])
  })

  test("what is finished stays the same object", () => {
    const md = new Markdown()
    md.update("one\n\n- a\n- b\n\n| h |\n|---|\n| 1 |\n", true)
    const [one, list, table] = md.blocks as [MdBlock, MdBlock & { kind: "list" }, MdBlock & { kind: "table" }]
    md.update("one\n\n- a\n- b\n\n| h |\n|---|\n| 1 |\n| 2 |\n\nend", true)
    expect(md.blocks[0]).toBe(one)
    expect(md.blocks[1]).toBe(list)
    expect((md.blocks[2] as typeof table).rows[0]).toBe(table.rows[0]!)
    // What was given before is never changed.
    expect(table.rows.length).toBe(1)
  })

  test("text that does not go on from the last is read from the start", () => {
    const md = new Markdown()
    md.update("# a\n\nb")
    md.update("# c\n\nb")
    expect(shape(md.blocks)).toEqual(["h1 c", "b"])
    md.update("x")
    expect(shape(md.blocks)).toEqual(["x"])
  })
})

/** A small seeded random source (mulberry32). */
function random(seed: number) {
  let a = seed >>> 0
  const next = () => {
    a = (a + 0x6d2b79f5) >>> 0
    let t = a
    t = Math.imul(t ^ (t >>> 15), t | 1)
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61)
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296
  }
  return { int: (lo: number, hi: number) => lo + Math.floor(next() * (hi - lo + 1)) }
}

const PARTS = [
  "a", "word ", "  ", "    ", "\t", "\n", "\n", "\n\n", "- ", "* ", "1. ", "2) ", "> ", "# ", "```", "~~~", "`", "**", "*", "_", "~~", "[", "![", "](", ")", "(",
  "https://x.dev/a", "javascript:x", "mailto:a@b.c", "<", ">", "|", "|---|", "| a | b |\n|---|---|\n", ":-:", "---", "\\", "&lt;", "&#x41;", "[x] ", "😀", "\ud83d", "\u202e", "\u00a0", "\r", "\0", '"',
]

describe("any text", () => {
  test("streamed in any pieces, it reads as the whole does, and what was drawn never changes", () => {
    for (let seed = 1; seed <= 1500; seed++) {
      const r = random(seed)
      let text = ""
      for (let n = r.int(1, 60); n > 0; n--) text += PARTS[r.int(0, PARTS.length - 1)]
      const md = new Markdown()
      const drawn: { blocks: readonly MdBlock[]; was: string }[] = []
      for (let at = 0; at < text.length; ) {
        at += r.int(1, 9)
        md.update(text.slice(0, at), r.int(0, 1) === 1)
        drawn.push({ blocks: md.blocks, was: JSON.stringify(md.blocks) })
      }
      md.update(text)
      const same = JSON.stringify(md.blocks) === JSON.stringify(read(text)) && drawn.every((d) => JSON.stringify(d.blocks) === d.was)
      if (!same) throw new Error(`seed ${seed}: ${JSON.stringify(text)}`)
      check(md.blocks, seed)
    }
  })

  test("a long paragraph is read in pieces, the same while streaming", () => {
    const text = "Some *words* with `code` 😀 and https://x.dev/a. ".repeat(400)
    const md = new Markdown()
    for (let at = 0; at < text.length; at += 777) md.update(text.slice(0, at), true)
    md.update(text)
    expect(md.blocks).toEqual(read(text))
    const [only] = md.blocks as [MdBlock & { kind: "paragraph" }]
    expect(plain(only.inline)).toBe(text.replace(/[*`]/g, "").trimEnd())
  })
})

/** What must hold in every answer: links only to where they may go, whole rows, a depth that can be drawn. */
function check(blocks: readonly MdBlock[], seed: number) {
  const bad = (what: string) => {
    throw new Error(`seed ${seed}: ${what}`)
  }
  const pieces = (items: Inline[], inLink: boolean) => {
    for (const i of items) {
      if (i.kind === "link" && (inLink || !/^(https?:\/\/|mailto:)/.test(i.url))) bad("a link")
      if ("children" in i) pieces(i.children, inLink || i.kind === "link")
    }
  }
  for (const b of blocks) {
    if ("inline" in b) pieces(b.inline, false)
    if (b.kind === "quote") check(b.blocks, seed)
    if (b.kind === "list") for (const i of b.items) check(i.blocks, seed)
    if (b.kind === "table") {
      if (b.rows.some((row) => row.length !== b.head.length) || b.align.length !== b.head.length) bad("a row")
      for (const row of [b.head, ...b.rows]) for (const cell of row) pieces(cell, false)
    }
  }
}

function deepest(value: unknown): number {
  if (typeof value !== "object" || value === null) return 0
  return 1 + Math.max(0, ...Object.values(value).map(deepest))
}

describe("cost", () => {
  const SIZE = 200_000
  const long = (part: string) => part.repeat(Math.ceil(SIZE / part.length)).slice(0, SIZE)
  const took = (run: () => void) => {
    const from = performance.now()
    run()
    return performance.now() - from
  }

  // Bounds are far above what it takes (tens of ms), and far below what
  // reading the whole again for each piece would (minutes).
  const HOSTILE: Record<string, string> = {
    stars: long("*"), "star pairs": long("*a"), "star openers": long("a **b"), "mixed marks": long("*_"), brackets: long("["), images: long("!["), "links open": long("[a]("),
    "links nested": long("[a](("), angles: long("<a"), ticks: long("`"), "tick runs": Array.from({ length: 630 }, (_, n) => "`".repeat(n + 1)).join(" "), quotes: long(">"),
    "quoted lines": long("> > > a\n"), dashes: long("- "), "list depth": long("- - - a\n"), spaces: `a${long(" ")}b`, "spaces in a heading": `# a${long(" ")}#b`, hashes: `# ${long("#")}a`,
    pipes: long("|"), "pipe lines": `|${"a|".repeat(100)}\n|${"-|".repeat(100)}\n${long("|\n")}`, "many heads": long("|a\n|-\n"), urls: long("https://"), "url tail": `https://x.dev/${long(")")}`,
    ampersands: long("&#"), escapes: long("\\"), newlines: long("\n"), "short lines": long("a\n\n"), tabs: long("\t- "), dots: `[${long("a.")}](https://x.dev)`, "links touching": long("[a](https://x.dev)"), "words of links": long("a.[b](https://x.dev) "), "rule almost": `${long("- ")}x`,
  }

  for (const [name, text] of Object.entries(HOSTILE)) {
    test(`200 KB of hostile text is read in little time, and no deeper than can be drawn: ${name}`, () => {
      const ms = took(() => {
        const blocks = read(text)
        read(text, true)
        expect(deepest(blocks)).toBeLessThan(200)
      })
      if (process.env.SHOW_COST && ms > 50) console.log(`${name}: ${Math.round(ms)} ms`)
      if (ms > 2000) throw new Error(`${ms} ms`)
    })
  }

  const STREAMED: Record<string, string> = {
    "a usual answer": long("## Part\n\nSome **bold** text with `code` and a [link](https://x.dev/a).\n\n- one\n- two\n\n```ts\nconst a = 1\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n"),
    "one code block": `\`\`\`ts\n${long("const value = call(1, 'two') // three\n")}`,
    "one list": long("- an item with **bold** text\n"),
    "one table": `| a | b |\n|---|---|\n${long("| some text | `more` |\n")}`,
    "one paragraph": long("words with *emphasis* and more "),
    "one line of code": `\`\`\`\n${long("x")}`,
    "one word": long("x"),
    "one quote": long("> some words in it\n"),
  }
  for (const [name, text] of Object.entries(STREAMED)) {
    test(`200 KB streamed 40 characters at a time: ${name}`, () => {
      const md = new Markdown()
      const ms = took(() => {
        for (let at = 40; at < text.length + 40; at += 40) md.update(text.slice(0, at), true)
      })
      if (ms > 5000) throw new Error(`${ms} ms`)
      if (process.env.SHOW_COST) console.log(`${name}: ${Math.round(ms)} ms for 5000 updates`)
      md.update(text)
      expect(JSON.stringify(md.blocks) === JSON.stringify(read(text))).toBe(true)
    })
  }
})

describe("code colours", () => {
  test("a line keeps its text", () => {
    const line = "export const a = call(12, 'x', Type) // 😀 end"
    expect(codeLine(line, "ts").map((b) => b.text).join("")).toBe(line)
    expect(codeLine(line, "ts").filter((b) => b.kind !== "plain" && b.kind !== "punct")).toEqual([
      { kind: "keyword", text: "export" },
      { kind: "keyword", text: "const" },
      { kind: "call", text: "call" },
      { kind: "number", text: "12" },
      { kind: "string", text: "'x'" },
      { kind: "type", text: "Type" },
      { kind: "comment", text: "// 😀 end" },
    ])
    expect(codeLine("# hi", "sh")).toEqual([{ kind: "comment", text: "# hi" }])
    expect(codeLine("+a", "diff")).toEqual([{ kind: "add", text: "+a" }])
    expect(codeLine("", "ts")).toEqual([])
  })

  test("any line, whole and soon", () => {
    for (let seed = 1; seed <= 300; seed++) {
      const r = random(seed)
      let text = ""
      for (let n = r.int(0, 40); n > 0; n--) text += PARTS[r.int(0, PARTS.length - 1)]!.replaceAll("\n", "")
      expect(codeLine(text, ["ts", "py", "sql", "rust", "diff", ""][seed % 6]!).map((b) => b.text).join("")).toBe(text)
    }
  })
})
