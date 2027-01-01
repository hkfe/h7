// The licences that go with the installers: H7's own, and those of what is
// built into the app and h7-server.

import { spawnSync } from "node:child_process"
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs"
import { dirname, join } from "node:path"

import { DESKTOP, ROOT, type Target, TARGETS } from "./installers"

/** One thing by others in the installers. */
export interface Part {
  /** With its version. */
  name: string
  /** As its package says it: an SPDX expression. */
  licence: string
  /** Where its source is: the MPL asks for that. */
  source: string
  texts: string[]
}

/** What is read of `cargo metadata`. */
export interface Metadata {
  packages: Crate[]
  resolve: { nodes: { id: string; deps: { pkg: string }[] }[] }
}
export interface Crate {
  id: string
  name: string
  version: string
  license: string | null
  license_file: string | null
  authors: string[]
  repository: string | null
  /** null for a crate of this repository. */
  source: string | null
  manifest_path: string
}

function cargo(folder: string, ...args: string[]): string {
  const done = spawnSync("cargo", args, { cwd: folder, encoding: "utf8", maxBuffer: 1 << 28 })
  if (done.status !== 0) throw new Error(`cargo ${args[0]} failed in ${folder}: ${done.error?.message ?? done.stderr}`)
  return done.stdout
}

/** The crates by others that are linked into the program `root`. */
function linkedInto(root: string, folder: string, target: Target): Crate[] {
  // `metadata` joins what a crate is asked for by macros and by the program;
  // `tree` keeps them apart, so it says what is linked. Macros run while building.
  const tree = cargo(folder, "tree", "--locked", "--package", root, "--edges", "normal,no-proc-macro", "--target", target, "--prefix", "none", "--format", "{p}")
  return linked(tree, JSON.parse(cargo(folder, "metadata", "--locked", "--format-version", "1", "--filter-platform", target)) as Metadata)
}

/** The crates of `cargo tree` that are not ours, and the C code they bring. */
export function linked(tree: string, data: Metadata): Crate[] {
  const listed = new Set([...tree.matchAll(/^(\S+) v(\S+)/gm)].map(([, name, version]) => `${name} ${version}`))
  const crates = new Map(data.packages.map((crate) => [crate.id, crate]))
  const found = new Set(data.packages.filter(({ name, version }) => listed.has(`${name} ${version}`)))
  if (found.size < listed.size) throw new Error(`cargo metadata does not know all of cargo tree's ${listed.size} crates`)
  // Luau is in a `-src` crate: it is asked for only while building, but what it compiles is linked.
  for (const { id, deps } of data.resolve.nodes) {
    if (!found.has(crates.get(id)!)) continue
    for (const { pkg } of deps) if (crates.get(pkg)!.name.endsWith("-src")) found.add(crates.get(pkg)!)
  }
  return [...found].filter((crate) => crate.source !== null)
}

const unix = (text: string) => text.replaceAll("\r\n", "\n").replace(/[ \t]+$/gm, "").trim()
const read = (path: string) => unix(readFileSync(path, "utf8"))

/** Whether `licence` lets us take the MIT licence alone. */
export function offersMit(licence: string): boolean {
  return !/\bAND\b/i.test(licence) && licence.split(/\s+OR\s+|\s*\/\s*/i).includes("MIT")
}

/** The licence texts in a package's folder. */
export function textsIn(folder: string, licence: string): string[] {
  const files: string[] = []
  for (const name of readdirSync(folder).sort()) {
    if (!/^(un)?licen[cs]e|^[a-z0-9.]+-licen[cs]e|^copying|^copyright|^notice/i.test(name) || /\.(rs|js|ts|json|toml|py|sh)$/i.test(name)) continue
    const path = join(folder, name)
    if (statSync(path).isDirectory()) files.push(...readdirSync(path).sort().map((inner) => join(path, inner)).filter((inner) => statSync(inner).isFile()))
    else files.push(path)
  }
  const mit = offersMit(licence) ? files.filter((path) => /\bmit\b/i.test(path.slice(folder.length).replaceAll("_", "-"))) : []
  return (mit.length > 0 ? mit : files).map(read).filter(Boolean)
}

/** H7's own licence without its copyright line: the MIT licence's words. */
function mitWords(): string {
  const text = read(join(ROOT, "LICENSE"))
  const words = text.slice(text.indexOf("Permission is hereby"))
  if (!words.startsWith("Permission") || !words.endsWith("SOFTWARE.")) throw new Error("LICENSE is not the MIT licence any more")
  return words
}

const mit = (holders: string) => `MIT License\n\nCopyright (c) ${holders}\n\n${mitWords()}`

/** The crates with their licence texts; one without a file gets the text it means. */
export function crateParts(crates: Crate[]): Part[] {
  const own = new Map(
    crates.map((crate) => {
      const folder = dirname(crate.manifest_path)
      const licence = crate.license ?? ""
      const texts = textsIn(folder, licence)
      const named = crate.license_file && join(folder, crate.license_file)
      return [crate.id, texts.length === 0 && named && existsSync(named) ? [read(named)] : texts]
    }),
  )
  return crates.map((crate): Part => {
    const licence = crate.license ?? "see its text"
    let texts = own.get(crate.id)!
    if (texts.length === 0) {
      // Crates of one repository often leave the file out of all but one.
      const sibling = crates.find((other) => crate.repository && other.repository === crate.repository && other.license === crate.license && own.get(other.id)!.length > 0)
      if (sibling) texts = own.get(sibling.id)!
      else if (offersMit(licence)) texts = [mit(crate.authors.join(", ") || `the authors of ${crate.name}`)]
      else if (licence === "MPL-2.0") texts = [mplFrom(own)]
      else if (offersApache(licence) && apacheFrom(own) !== undefined) texts = [apacheFrom(own)!]
      else throw new Error(`${crate.name} ${crate.version} (${licence}) comes without a licence text: add one to scripts/notices.ts`)
    }
    return { name: `${crate.name} ${crate.version}`, licence, source: `https://crates.io/crates/${crate.name}/${crate.version}`, texts: withNotices(texts) }
  })
}

/** A short text (an Apache NOTICE, a pointer to the other files) goes with the first full licence text, not alone. */
function withNotices(texts: string[]): string[] {
  const short = (text: string) => text.length < 200
  const full = texts.filter((text) => !short(text))
  if (full.length === 0 || full.length === texts.length) return texts
  return [[full[0], ...texts.filter(short)].join("\n\n"), ...full.slice(1)]
}

/** The MPL names no holder: its text is the same in every crate. */
function mplFrom(own: Map<string, string[]>): string {
  for (const texts of own.values()) {
    const text = texts.find((text) => text.startsWith("Mozilla Public License"))
    if (text) return text
  }
  throw new Error("no crate brings the text of the MPL 2.0: add it to scripts/notices.ts")
}

/** Whether `licence` lets us take the Apache 2.0 licence alone. */
export function offersApache(licence: string): boolean {
  return !/\bAND\b/i.test(licence) && licence.split(/\s+OR\s+|\s*\/\s*/i).includes("Apache-2.0")
}

/** The Apache 2.0 licence names no holder either: its text is the same in every crate. */
function apacheFrom(own: Map<string, string[]>): string | undefined {
  for (const texts of own.values()) {
    const text = texts.find((text) => /^Apache License\s+Version 2\.0, January 2004/.test(text))
    if (text) return text
  }
  return undefined
}

interface Lock {
  packages: Record<string, { version: string; dev?: boolean; resolved?: string }>
}

/** The texts of npm packages that ship none, as their repositories have them. */
const NPM_TEXTS: Record<string, string> = {
  "@bufbuild/protobuf": "protobuf-es.txt",
}

/** The npm packages the page is built from; its fonts come from `fonts`. H7's own (`file:`, the SDK) are under its licence. */
function pageParts(): Part[] {
  const lock = JSON.parse(readFileSync(join(DESKTOP, "package-lock.json"), "utf8")) as Lock
  return Object.entries(lock.packages)
    .filter(([path, { dev, resolved }]) => path !== "" && !dev && !path.includes("/@fontsource/") && !resolved?.startsWith("file:"))
    .map(([path, { version }]): Part => {
      const folder = join(DESKTOP, path)
      const name = path.slice(path.lastIndexOf("node_modules/") + "node_modules/".length)
      if (!existsSync(folder)) throw new Error(`${folder} is missing: run npm ci in clients/desktop`)
      const { license = "" } = JSON.parse(readFileSync(join(folder, "package.json"), "utf8")) as { license?: string }
      const known = NPM_TEXTS[name]
      const texts = known ? [read(join(DESKTOP, "packaging", "licenses", known))] : textsIn(folder, license)
      if (texts.length === 0 && !offersMit(license)) throw new Error(`${name} ${version} (${license}) comes without a licence text`)
      return { name: `${name} ${version}`, licence: license, source: `https://www.npmjs.com/package/${name}/v/${version}`, texts: texts.length > 0 ? texts : [mit(`the authors of ${name}`)] }
    })
}

function fonts(): Part[] {
  const font = (name: string, file: string, source: string): Part => ({ name, licence: "OFL-1.1", source, texts: [read(join(DESKTOP, "public", "licenses", file))] })
  return [font("Geist (font)", "geist.txt", "https://github.com/vercel/geist-font"), font("JetBrains Mono (font)", "jetbrains-mono.txt", "https://github.com/JetBrains/JetBrainsMono")]
}

/** What is in the programs and comes from no package list. */
function others(target: Target): Part[] {
  const rust: Part = {
    name: "The Rust standard library",
    licence: "MIT OR Apache-2.0",
    source: "https://github.com/rust-lang/rust",
    texts: [mit("The Rust Project Developers (see https://thanks.rust-lang.org)")],
  }
  if (TARGETS[target] !== "windows") return [rust]
  const loader = read(join(DESKTOP, "packaging", "windows", "webview2-loader.txt"))
  return [rust, { name: "WebView2 loader", licence: "BSD-3-Clause", source: "https://www.nuget.org/packages/Microsoft.Web.WebView2", texts: [loader] }]
}

const RULE = "=".repeat(80)
const byName = (a: { name: string }, b: { name: string }) => a.name.localeCompare(b.name, "en")

/** One text per licence, under the names of all it stands for. */
export function render(parts: Part[]): string {
  const groups = new Map<string, { text: string; of: Part[] }>()
  for (const part of [...parts].sort(byName)) {
    for (const text of part.texts) {
      // Line breaks differ between copies of one text.
      const key = text.replace(/\s+/g, " ")
      const group = groups.get(key) ?? { text, of: [] }
      if (!group.of.includes(part)) group.of.push(part)
      groups.set(key, group)
    }
  }
  const sections = [...groups.values()].map(({ text, of }) => {
    const names = of.map(({ name, licence, source }) => `${name} (${licence})\n    ${source}`)
    return `${RULE}\n${names.join("\n")}\n${RULE}\n\n${text}\n`
  })
  return `The H7 desktop app and h7-server are built with the work of others, listed here\nwith its licences and where its source is.\n\n${sections.join("\n\n")}`
}

/** All that is by others in the installers for `target`. */
export function parts(target: Target): Part[] {
  const crates = new Map<string, Crate>()
  for (const [folder, root] of [[ROOT, "h7-server"], [join(DESKTOP, "src-tauri"), "h7-desktop"]] as const) {
    // One version is in both; its id is the same.
    for (const crate of linkedInto(root, folder, target)) crates.set(crate.id, crate)
  }
  return [...crateParts([...crates.values()]), ...pageParts(), ...fonts(), ...others(target)]
}

/** The text of THIRD-PARTY.txt for `target`. */
export function notices(target: Target): string {
  return render(parts(target))
}

/** The text of LICENSE.txt: H7's own, and where the others' are. */
export function license(): string {
  return `${read(join(ROOT, "LICENSE"))}\n\nWhat H7 is built with, by others, has its own licences: see THIRD-PARTY.txt\n(on Linux in /usr/lib/h7-desktop).\n`
}
