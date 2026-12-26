// Item 5: images as `[Image #N]` chips (clipboard, pasted or dropped
// paths), other files as `@path`, `@` completion, and what goes to the
// server. The real clipboard is never read: tests give a fake.

import { afterAll, afterEach, describe, expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { dimensions, fuzzy, imageOf, MAX_MESSAGE, mention, mentionAt, messageTooBig, pastedPath, sniff } from "../src/input/attach"
import { Composer } from "../src/input/composer"
import { char, ctrl, key } from "../src/input/key"
import type { ClientMessage } from "../src/protocol"
import { frameText, screen } from "../src/ui/screen"
import { catalogWorld, press, type, waitFor, type World, world } from "./helpers"

const PNG = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3])
const JPEG = new Uint8Array([0xff, 0xd8, 0xff, 0xe0, 9, 9])
const png = { media_type: "image/png", data: Buffer.from(PNG).toString("base64") }
const jpeg = { media_type: "image/jpeg", data: Buffer.from(JPEG).toString("base64") }

const dir = mkdtempSync(join(tmpdir(), "h7-attach-"))
mkdirSync(join(dir, "src", "state"), { recursive: true })
mkdirSync(join(dir, "node_modules", "x"), { recursive: true })
mkdirSync(join(dir, "my shots"), { recursive: true })
writeFileSync(join(dir, "src", "state", "app.ts"), "app")
writeFileSync(join(dir, "src", "main.ts"), "main")
writeFileSync(join(dir, "node_modules", "x", "app.js"), "skip")
writeFileSync(join(dir, "notes.txt"), "notes")
writeFileSync(join(dir, "shot.png"), PNG)
writeFileSync(join(dir, "my shots", "screen 1.png"), PNG)
writeFileSync(join(dir, "fake.png"), "not an image")
afterAll(() => rmSync(dir, { recursive: true, force: true }))

let w: World | undefined
afterEach(async () => {
  await w?.close()
  w = undefined
})

const sent = (w: World, type: ClientMessage["type"]) => w.server.received.filter((m) => m.type === type)

describe("chips in the composer", () => {
  test("an image is one [Image #N] chip; Backspace removes it whole; the message keeps its label", () => {
    const c = new Composer()
    c.insert("compare ")
    c.attach(png)
    c.insert(" and ")
    c.attach(jpeg)
    expect(c.text()).toBe("compare [Image #1] and [Image #2]")
    c.backspace()
    expect(c.text()).toBe("compare [Image #1] and ")
    c.attach(jpeg)
    expect(c.text()).toBe("compare [Image #1] and [Image #2]")
    const message = c.takeMessage()
    expect(message).toEqual({ text: "compare [Image #1] and [Image #2]", images: [png, jpeg] })
    expect(c.text()).toBe("")
  })

  test("chips survive arrow-up history: a recalled message sends its images again", () => {
    const c = new Composer()
    c.attach(png)
    c.insert(" what is this?")
    c.takeMessage()
    c.insert("next")
    c.take()
    c.up()
    c.up()
    expect(c.text()).toBe("[Image #1] what is this?")
    expect(c.images()).toEqual([png])
    // Still one chip: the cursor at the end, Backspace takes the text, then the chip whole.
    // The cursor steps over the chip, never into it.
    c.home()
    c.right()
    expect(c.beforeCursor()).toBe("[Image #1]")
    c.left()
    expect(c.beforeCursor()).toBe("")
    c.end()
    for (let i = 0; i < " what is this?".length; i++) c.backspace()
    c.backspace()
    expect(c.text()).toBe("")
    expect(c.images()).toEqual([])
    c.up()
    c.up()
    expect(c.text()).toBe("[Image #1] what is this?")
    expect(c.takeMessage().images).toEqual([png])
  })

  test("a chip never splits across rows", () => {
    const c = new Composer()
    c.insert("look at this one ")
    c.attach(png)
    const rows = c.layout(22).rows
    expect(rows).toContain("[Image #1]")
  })
})

describe("what a paste is", () => {
  test("one absolute path to a file: an image or another file; quoted or file://", () => {
    expect(pastedPath(join(dir, "shot.png"))).toEqual({ kind: "image", path: join(dir, "shot.png") })
    expect(pastedPath(`"${join(dir, "my shots", "screen 1.png")}"`)).toEqual({ kind: "image", path: join(dir, "my shots", "screen 1.png") })
    expect(pastedPath(`  ${join(dir, "notes.txt")}  `)?.kind).toBe("file")
    const url = `file://${process.platform === "win32" ? "/" : ""}${join(dir, "shot.png").replaceAll("\\", "/")}`
    expect(pastedPath(url)?.kind).toBe("image")
  })

  test("a file:// paste with a bad escape stays text and does not throw", () => {
    expect(pastedPath("file://100%")).toBeUndefined()
    expect(pastedPath("file:///tmp/a%zzb.png")).toBeUndefined()
  })

  test("a shell-escaped dropped path is attached", () => {
    const spaced = join(dir, "my shots", "screen 1.png")
    expect(pastedPath(spaced.replace("screen 1", "screen\\ 1"))).toEqual({ kind: "image", path: spaced })
    if (process.platform === "win32") return
    const own = mkdtempSync(join(tmpdir(), "h7-escaped-"))
    try {
      const odd = join(own, "it's (a) & b.png")
      writeFileSync(odd, PNG)
      const escaped = odd.replace(/([ '()&])/g, "\\$1")
      expect(pastedPath(escaped)).toEqual({ kind: "image", path: odd })
    } finally {
      rmSync(own, { recursive: true, force: true })
    }
  })

  test("text, a folder, several lines or a missing path stay text", () => {
    expect(pastedPath("hello world")).toBeUndefined()
    expect(pastedPath(join(dir, "src"))).toBeUndefined()
    expect(pastedPath(`${join(dir, "notes.txt")}\n${join(dir, "shot.png")}`)).toBeUndefined()
    expect(pastedPath(join(dir, "nope.png"))).toBeUndefined()
  })

  // A pasted word that names a file stays a word; a network path is never looked up.
  test("a bare name, a relative path and a network path stay text", () => {
    expect(pastedPath("notes.txt")).toBeUndefined()
    expect(pastedPath("./notes.txt")).toBeUndefined()
    expect(pastedPath("\\\\host\\share\\x.png")).toBeUndefined()
    expect(pastedPath("\\\\host@80\\x")).toBeUndefined()
    expect(pastedPath("//host/share/x.png")).toBeUndefined()
    expect(pastedPath("file://host/share/x.png")).toBeUndefined()
    expect(pastedPath("file:////host/share/x.png")).toBeUndefined()
  })

  test("an image is known by its bytes, and a large one is refused", () => {
    expect(sniff(PNG)).toBe("image/png")
    expect(sniff(JPEG)).toBe("image/jpeg")
    expect(sniff(new TextEncoder().encode("GIF89a"))).toBe("image/gif")
    expect(imageOf(new TextEncoder().encode("hello"))).toBe("that is not a PNG, JPEG, GIF or WebP image")
    const big = new Uint8Array(6 * 1024 * 1024)
    big.set(PNG)
    expect(imageOf(big)).toBe("that image is 6.0 MB: images can be at most 3.75 MB")
    // The API's limit is on the base64: 4.4 MB is over it, 3.75 MB is not.
    const over = new Uint8Array(Math.round(4.4 * 1024 * 1024))
    over.set(PNG)
    expect(imageOf(over)).toBe("that image is 4.4 MB: images can be at most 3.75 MB")
    const most = new Uint8Array(3.75 * 1024 * 1024)
    most.set(PNG)
    expect(typeof imageOf(most)).toBe("object")
    expect((imageOf(most) as { data: string }).data.length).toBe(5 * 1024 * 1024)
    expect(imageOf(PNG)).toEqual(png)
  })

  // Only the bytes were checked: an image over the API's 8000 px a side got through.
  test("an image wider or taller than 8000 pixels is refused", () => {
    const png = (w: number, h: number) => {
      const b = new Uint8Array(33)
      b.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52])
      new DataView(b.buffer).setUint32(16, w)
      new DataView(b.buffer).setUint32(20, h)
      return b
    }
    expect(dimensions(png(9000, 10), "image/png")).toEqual([9000, 10])
    expect(imageOf(png(9000, 10))).toBe("that image is 9000x10 pixels: images can be at most 8000 pixels on a side")
    expect(typeof imageOf(png(8000, 8000))).toBe("object")
    const gif = new Uint8Array([0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x50, 0x1f, 0x02, 0x00])
    expect(dimensions(gif, "image/gif")).toEqual([8016, 2])
    // A JPEG: SOI, an APP0 segment, then SOF0 with height 9001 and width 20.
    const jpeg = new Uint8Array([0xff, 0xd8, 0xff, 0xe0, 0x00, 0x04, 0, 0, 0xff, 0xc0, 0x00, 0x11, 8, 0x23, 0x29, 0x00, 0x14, 3, 0, 0])
    expect(dimensions(jpeg, "image/jpeg")).toEqual([20, 9001])
    expect(typeof imageOf(jpeg)).toBe("string")
    expect(dimensions(PNG, "image/png")).toBeUndefined()
  })

  test("@path is relative inside the folder, with / and quotes for spaces", () => {
    expect(mention(join(dir, "src", "main.ts"), dir)).toBe("@src/main.ts")
    expect(mention(join(dir, "my shots", "screen 1.png"), dir)).toBe('@"my shots/screen 1.png"')
    expect(mention(join(dir, "notes.txt"), join(dir, "src"))).toBe(`@${join(dir, "notes.txt").replaceAll("\\", "/")}`)
  })
})

describe("the app", () => {
  test("a pasted or dropped image path becomes a chip; another file @path; an unreadable image says why", async () => {
    w = await world(undefined, dir)
    w.app.paste(join(dir, "shot.png"))
    expect(w.app.composer.text()).toBe("[Image #1]")
    w.app.paste(` ${join(dir, "notes.txt")}`)
    expect(w.app.composer.text()).toBe("[Image #1]@notes.txt ")
    w.app.paste(join(dir, "fake.png"))
    expect(w.app.composer.text()).toBe("[Image #1]@notes.txt ")
    expect(w.app.toastText()).toBe("that is not a PNG, JPEG, GIF or WebP image")
    // Text stays text.
    w.app.paste("just words")
    expect(w.app.composer.text()).toBe("[Image #1]@notes.txt just words")
  })

  test("Ctrl+V and Alt+V take the clipboard's image; without one, a toast", async () => {
    let clip: Uint8Array | undefined = PNG
    let asked = 0
    w = await world(undefined, dir, {
      clipboard: async () => {
        asked++
        return clip
      },
    })
    type(w.app, "see ")
    press(w.app, ctrl("v"))
    await waitFor(() => w!.app.composer.text() === "see [Image #1]", "the chip")
    press(w.app, { name: "char", char: "v", alt: true })
    await waitFor(() => w!.app.composer.text() === "see [Image #1][Image #2]", "the second chip")
    clip = undefined
    press(w.app, ctrl("v"))
    await waitFor(() => w!.app.toastText() === "No image on the clipboard", "the toast")
    expect(asked).toBe(3)
    expect(w.app.composer.text()).toBe("see [Image #1][Image #2]")
  })

  // A slow clipboard attached its image into whatever the input held by then, once per press.
  test("a clipboard image that comes after the message went is dropped; a second press waits for the first", async () => {
    let release: (bytes: Uint8Array) => void = () => {}
    let asked = 0
    w = await world(undefined, dir, {
      clipboard: () => {
        asked++
        return new Promise<Uint8Array>((resolve) => (release = resolve))
      },
    })
    type(w.app, "see")
    press(w.app, ctrl("v"))
    press(w.app, ctrl("v"))
    expect(asked).toBe(1)
    expect(w.app.toastText()).toBe("Reading the clipboard…")
    press(w.app, "enter")
    await waitFor(() => sent(w!, "session.send").length === 1, "the send")
    release(PNG)
    await waitFor(() => w!.app.toastText()?.includes("paste it again") === true, "the toast")
    expect(w.app.composer.text()).toBe("")
    // The next press reads again.
    press(w.app, ctrl("v"))
    expect(asked).toBe(2)
  })

  test("a message with images goes as session.send attachments; recalled, it sends them again", async () => {
    w = await world(undefined, dir, { clipboard: async () => PNG })
    type(w.app, "what is ")
    press(w.app, ctrl("v"))
    await waitFor(() => w!.app.composer.text().includes("[Image #1]"), "the chip")
    type(w.app, "?")
    press(w.app, "enter")
    await waitFor(() => sent(w!, "session.send").length === 1, "the send")
    expect(sent(w, "session.send")[0]).toMatchObject({
      text: "what is [Image #1]?",
      attachments: [{ kind: "image", media_type: "image/png", data: png.data }],
    })
    await waitFor(() => w!.turns() === 1, "the turn")
    press(w.app, "up")
    expect(w.app.composer.text()).toBe("what is [Image #1]?")
    press(w.app, "enter")
    await waitFor(() => sent(w!, "session.send").length === 2, "the second send")
    expect(sent(w, "session.send")[1]).toMatchObject({ attachments: [{ kind: "image", data: png.data }] })
    // Without images, no attachments at all.
    await waitFor(() => w!.turns() === 2, "the second turn")
    type(w.app, "plain")
    press(w.app, "enter")
    await waitFor(() => sent(w!, "session.send").length === 3, "the third send")
    expect(sent(w, "session.send")[2]).not.toHaveProperty("attachments")
  })

  test("a message too large for the server, or with too many images, is refused", () => {
    expect(messageTooBig("hi", [png, jpeg])).toBeUndefined()
    expect(messageTooBig("hi", Array(11).fill(png))).toBe("11 images: a message takes at most 10")
    const shot = { media_type: "image/png", data: "A".repeat(5_600_000) }
    expect(messageTooBig("see", [shot, shot, shot])).toBe("this message is 16.0 MB: a message can be at most 12 MB, images included")
    expect(messageTooBig("x".repeat(MAX_MESSAGE), [])).toContain("at most 12 MB")
  })

  // Three large screenshots made a line over 16 MiB: the server dropped
  // the window and the message was lost.
  test("Enter on a message too large keeps it in the input and sends nothing", async () => {
    w = await world(undefined, dir)
    const shot = { media_type: "image/png", data: "A".repeat(5_600_000) }
    type(w.app, "see ")
    for (let i = 0; i < 3; i++) w.app.composer.attach(shot)
    press(w.app, "enter")
    expect(w.app.toastText()).toContain("at most 12 MB")
    expect(w.app.composer.text()).toBe("see [Image #1][Image #2][Image #3]")
    expect(w.app.composer.images()).toHaveLength(3)
    expect(sent(w, "session.send")).toHaveLength(0)
  })

  test("@ completes paths in the folder, in the menu's style; tab puts it in; esc closes it", async () => {
    w = await world(undefined, dir)
    type(w.app, "fix @app")
    expect(w.app.mentions()?.[0]).toBe("src/state/app.ts")
    // node_modules is not looked in.
    expect(w.app.mentions()).not.toContain("node_modules/x/app.js")
    const rows = frameText(screen(w.app, 70, 24))
    expect(rows.some((r) => /── @app ─+ 1 file ──/.test(r))).toBe(true)
    expect(rows.some((r) => r.startsWith(" ▌   src/state/app.ts"))).toBe(true)
    press(w.app, "tab")
    expect(w.app.composer.text()).toBe("fix @src/state/app.ts ")
    expect(w.app.mentions()).toBeUndefined()
    // Enter completes too, and does not send.
    type(w.app, "and @mai")
    press(w.app, "enter")
    expect(w.app.composer.text()).toBe("fix @src/state/app.ts and @src/main.ts ")
    expect(sent(w, "session.send")).toEqual([])
    // Esc closes the list until the text changes.
    type(w.app, "@no")
    press(w.app, "escape")
    type(w.app, "t")
    expect(w.app.mentions()?.[0]).toBe("notes.txt")
    press(w.app, "escape")
    expect(w.app.mentions()).toBeUndefined()
    press(w.app, "enter")
    await waitFor(() => sent(w!, "session.send").length === 1, "the send")
    expect(sent(w, "session.send")[0]).toMatchObject({ text: "fix @src/state/app.ts and @src/main.ts @not" })
  })

  test("a new command list leaves the @ list's highlight where it is", async () => {
    w = await catalogWorld(undefined, dir)
    type(w.app, "fix @s")
    const files = w.app.mentions()!
    expect(files.length).toBeGreaterThan(1)
    press(w.app, "down")
    await w!.written(() => w!.server.relist())
    expect(w.app.menuSelected).toBe(1)
    press(w.app, "tab")
    expect(w.app.composer.text()).toContain(files[1]!)
  })

  test("fuzzy matching ranks a name match first", () => {
    const files = ["docs/application.md", "src/state/app.ts", "tui/a/p/p.ts"]
    expect(fuzzy("app", files)).toEqual(["src/state/app.ts", "docs/application.md", "tui/a/p/p.ts"])
    expect(fuzzy("zzz", files)).toEqual([])
    expect(mentionAt("see @sr")).toBe("sr")
    expect(mentionAt("mail@host")).toBeUndefined()
    expect(mentionAt("@")).toBe("")
    expect(char("x").name).toBe("char")
    expect(key("tab").name).toBe("tab")
  })
})
