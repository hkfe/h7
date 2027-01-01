import { describe, expect, test } from "bun:test"

import { lineEndings, oneLine, parts, reveal, straight } from "../src/view/unseen"

const shown = (text: string) =>
  reveal(text)
    .map((piece) => piece.text)
    .join("")

describe("an input with what does not show", () => {
  test("plain text is one piece, its line breaks kept", () => {
    expect(reveal("rm -rf build\nls")).toEqual([{ text: "rm -rf build\nls", escape: false }])
    expect(reveal("a\r\nb")).toEqual([{ text: "a\nb", escape: false }])
    expect(reveal("")).toEqual([])
  })

  test("controls, bidi and zero-width characters are escapes", () => {
    expect(reveal("a\u202Eb")).toEqual([
      { text: "a", escape: false },
      { text: "<U+202E>", escape: true, was: "\u202E" },
      { text: "b", escape: false },
    ])
    expect(shown("a\tb\rc\u200Bd\u0007e\u2028f\u3164g\u{E0041}")).toBe("a\\tb\\rc<U+200B>d<U+0007>e<U+2028>f<U+3164>g<U+E0041>")
  })

  test("spaces that end a line show, others stay spaces", () => {
    expect(shown("a b  \nc ")).toBe("a b<U+0020><U+0020>\nc<U+0020>")
  })

  test("each escape knows what it stands for", () => {
    const text = "a\tb\u202E\u200B c  \n d \u{E0041}"
    expect(reveal(text).map((piece) => piece.was ?? piece.text).join("")).toBe(text)
  })

  test("an emoji keeps what it is drawn with", () => {
    expect(shown("👨‍💻 ❤️")).toBe("👨‍💻 ❤️")
    expect(shown("a\u200Db")).toBe("a<U+200D>b")
  })
})

describe("a command or a path", () => {
  const exactly = (text: string) =>
    reveal(text, true)
      .map((piece) => piece.text)
      .join("")

  test("blanks that are no space, and a CR before a line's end, are escapes; in prose they are only typing", () => {
    expect(exactly("rm\u00a0-rf\u2003x\u2800y a\r\nb")).toBe("rm<U+00A0>-rf<U+2003>x<U+2800>y a\\r\nb")
    expect(exactly("a b\u3000c\u202e")).toBe("a b<U+3000>c<U+202E>")
    expect(shown("Bon\u00a0: \u3000a\r\nb")).toBe("Bon\u00a0: \u3000a\nb")
  })

  test("which part is one, and what is said of the line ends of the others", () => {
    expect(parts({ command: "a\r\nb", description: "x\u00a0y", content: "1\r\n2\r\n", more: "1\r\n2\n" })).toEqual([
      { text: "a\r\nb", exact: true },
      { name: "description", text: "x\u00a0y" },
      { name: "content", text: "1\r\n2\r\n", note: "line endings: CRLF" },
      { name: "more", text: "1\r\n2\n", note: "line endings: CRLF on 1 of 2 lines" },
    ])
    expect(["a", "a\n", "a\r\n"].map(lineEndings)).toEqual([undefined, "LF", "CRLF"])
  })
})

test("text to read keeps its order: what turns it goes, and in a title line breaks too", () => {
  expect(straight("a\u202eb\u2069\n\tc")).toBe("ab\n\tc")
  expect(oneLine("a\u202eb\u2066\nc\u0007")).toBe("ab c")
})

describe("the parts of an input", () => {
  test("a command comes first and every other key after it", () => {
    expect(parts({ description: "List", timeout: 5, command: "ls" })).toEqual([
      { text: "ls", exact: true },
      { name: "description", text: "List" },
      { name: "timeout", text: "5" },
    ])
  })

  test("nothing is left out: empty, unknown and nested values too", () => {
    expect(parts({ command: "", a: null, b: [1] })).toEqual([
      { name: "command", text: "", exact: true },
      { name: "a", text: "null" },
      { name: "b", text: "[\n  1\n]" },
    ])
    expect(parts(["x"])).toEqual([{ text: '[\n  "x"\n]' }])
    expect(parts("text")).toEqual([{ text: "text" }])
    expect(parts(undefined)).toEqual([])
  })

  test("a command that is no text is shown as it came", () => {
    expect(parts({ command: ["sh", "-c", "x"] })).toEqual([{ name: "command", text: '[\n  "sh",\n  "-c",\n  "x"\n]', exact: true }])
  })

  test("only the keys drawn another way are left to that", () => {
    expect(parts({ file_path: "a.ts", old_string: "a", new_string: "b", replace_all: true }, ["old_string", "new_string"])).toEqual([
      { text: "a.ts", exact: true },
      { name: "replace_all", text: "true" },
    ])
  })
})

test("a number that JavaScript cannot hold is said to be not exact, wherever it is", () => {
  const read = (json: string) => parts(JSON.parse(json))
  const note = "A number here is too large for this window to show exactly: its last digits may be others."
  expect(read('{"id":1234567890123456789,"note":"n"}')).toEqual([{ name: "id", text: "1234567890123456800", note }, { name: "note", text: "n" }])
  expect(read('{"to":[{"id":-9007199254740993}],"path":[9007199254740993]}').map((part) => part.note)).toEqual([note, note])
  expect(read("[9007199254740993]")[0]!.note).toBe(note)
  expect(read('{"id":9007199254740991,"at":0.1,"text":"1234567890123456789"}').map((part) => part.note)).toEqual([undefined, undefined, undefined])
})
