import { expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { hostTarget } from "../scripts/installers"
import { type Crate, crateParts, license, linked, type Metadata, notices, offersMit, type Part, parts, render, textsIn } from "../scripts/notices"

const part = (name: string, ...texts: string[]): Part => ({ name, licence: "MIT", source: `https://example.org/${name}`, texts })

test("what cargo tree lists is linked, and the C code it brings", () => {
  const crate = (name: string, source: string | null = "registry") => ({
    id: name, name, version: "1.0.0", license: "MIT", license_file: null, authors: [], repository: null, source, manifest_path: "",
  })
  const node = (id: string, ...deps: string[]) => ({ id, deps: deps.map((pkg) => ({ pkg })) })
  const data: Metadata = {
    packages: [crate("app", null), crate("ours", null), crate("lua"), crate("lua-src"), crate("macro"), crate("syn"), crate("cc"), crate("other-src")],
    resolve: { nodes: [node("app", "ours", "macro"), node("ours", "lua"), node("lua", "lua-src", "cc"), node("lua-src", "cc"), node("macro", "syn", "other-src")] },
  }
  const tree = "app v1.0.0 (/h7/app)\nours v1.0.0 (/h7/ours)\nlua v1.0.0\nlua v1.0.0 (*)\n"
  expect(linked(tree, data).map(({ name }) => name).sort()).toEqual(["lua", "lua-src"])
  expect(() => linked(`${tree}gone v2.0.0\n`, data)).toThrow("cargo metadata")
})

test("MIT is taken alone only where the choice is given", () => {
  for (const licence of ["MIT", "MIT OR Apache-2.0", "Apache-2.0/MIT", "Apache-2.0 / MIT", "Zlib OR Apache-2.0 OR MIT"]) expect(offersMit(licence)).toBe(true)
  for (const licence of ["", "Apache-2.0", "Apache-2.0 AND MIT", "(MIT OR Apache-2.0) AND Unicode-3.0", "MIT-0"]) expect(offersMit(licence)).toBe(false)
})

test("the licence files of a package are found", () => {
  const folder = mkdtempSync(join(tmpdir(), "h7-notices-"))
  try {
    mkdirSync(join(folder, "LICENSES"))
    const files = { "LICENSE-APACHE": "apache", LICENSE_MIT: "mit  \r\nwords\r\n", NOTICE: "notice", "license.rs": "code", "README.md": "readme", "LICENSES/ISC.txt": "isc" }
    for (const [name, text] of Object.entries(files)) writeFileSync(join(folder, name), text)
    expect(textsIn(folder, "MIT OR Apache-2.0")).toEqual(["mit\nwords"])
    expect(textsIn(folder, "Apache-2.0 AND MIT").sort()).toEqual(["apache", "isc", "mit\nwords", "notice"])
  } finally {
    rmSync(folder, { recursive: true, force: true })
  }
})

test("a text is there once, under all it stands for", () => {
  const text = render([part("b 1", "Copyright X\nand words"), part("a 1", "Copyright X and\nwords"), part("c 1", "Copyright Y")])
  expect(text.match(/Copyright X/g)).toHaveLength(1)
  expect(text).toMatch(/=\na 1 \(MIT\)\n {4}https:\/\/example.org\/a 1\nb 1 \(MIT\)/)
  expect(text.indexOf("Copyright X")).toBeLessThan(text.indexOf("Copyright Y"))
})

test("H7's own licence names the file with the others'", () => {
  expect(license()).toStartWith("MIT License\n\nCopyright (c) 2026 hkfe\n")
  expect(license()).toContain("THIRD-PARTY.txt")
})

test("a part with two texts has both", () => {
  const text = render([part("both 1", "the first words", "the second words")])
  expect(text).toContain("the first words")
  expect(text).toContain("the second words")
})

test("a crate without a licence file gets the text it means, or stops the build", () => {
  const folder = mkdtempSync(join(tmpdir(), "h7-crates-"))
  const crate = (name: string, license: string, text?: string): Crate => {
    mkdirSync(join(folder, name))
    if (text) writeFileSync(join(folder, name, "LICENSE"), text)
    return { id: name, name, version: "1.0.0", license, license_file: null, authors: [], repository: "https://example.org/one", source: "registry", manifest_path: join(folder, name, "Cargo.toml") }
  }
  const texts = (...crates: Crate[]) => crateParts(crates).at(-1)!.texts.join()
  try {
    const mpl = crate("mpl", "MPL-2.0", "Mozilla Public License Version 2.0")
    const mit = crate("mit", "MIT", "the words of mit")
    const apache = crate("apache", "Apache-2.0", "the words of apache")
    expect(texts(mit, crate("mit-2", "MIT"))).toBe("the words of mit")
    // One of the same repository, but under another licence, is no help.
    expect(texts(apache, crate("mit-3", "MIT"))).toMatch(/^MIT License\n\nCopyright \(c\) the authors of mit-3\n\nPermission is hereby/)
    expect(texts(mit, { ...mpl, repository: null }, { ...crate("mpl-2", "MPL-2.0"), repository: null })).toBe("Mozilla Public License Version 2.0")
    expect(() => texts(mit, crate("apache-2", "Apache-2.0"))).toThrow("apache-2 1.0.0 (Apache-2.0) comes without a licence text")
  } finally {
    rmSync(folder, { recursive: true, force: true })
  }
})

// cargo may have to fetch the packages of a system first. Who works on the
// page alone may have none; CI always has it.
test.skipIf(!Bun.which("cargo") && !process.env.CI)("everything in the installers has its licence text", () => {
  for (const target of new Set([hostTarget(), "x86_64-pc-windows-msvc", "aarch64-apple-darwin", "x86_64-unknown-linux-gnu"] as const)) {
    const all = parts(target)
    expect(all.filter(({ texts }) => texts.length === 0 || texts.some((text) => text.length < 200)).map(({ name }) => name)).toEqual([])
    const names = all.map(({ name }) => name.split(" ")[0])
    expect(names).toEqual(expect.arrayContaining(["tauri", "tokio", "luau0-src", "solid-js", "@tauri-apps/api", "Geist", "JetBrains"]))
    expect(all.map(({ name }) => name)).toContain("The Rust standard library")
    // Tools of the build are not in it.
    for (const tool of ["cc", "syn", "tauri-build", "vite", "typescript"]) expect(names).not.toContain(tool)
    expect(names.includes("WebView2")).toBe(target.includes("windows"))
    // The copyleft of the GPL would reach the app; nothing here has it alone.
    expect(all.filter(({ licence }) => /GPL/.test(licence) && !offersMit(licence)).map(({ name }) => name)).toEqual([])
  }
  const text = notices(hostTarget())
  expect(text).toContain("Mozilla Public License Version 2.0")
  expect(text).not.toContain("\r")
}, 300_000)
