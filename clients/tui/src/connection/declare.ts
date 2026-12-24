// Who this client is: the declaration a protocol-7 hello carries (see
// protocol/CHANGES.md). A label for the server's log and `h7 debug`, not
// an identity: the server grants nothing on it.

import { randomBytes } from "node:crypto"

import type { ClientDeclaration, ClientKind, Platform, ViewCaps } from "../protocol"
import { COMPONENT_NAMES } from "../view/components"

/** What this client understands. Not lanes yet: the app relies on its requests running in the order it sent them (a mode change before a send). */
export const CAPS = ["ui.screen", "ui.keys", "ui.list", "images", "errors.v2", "ui.form", "output.delta", "commands.claude", "update", "chips", "clipboard", "approvals.seen", "window.state"]

/** What plugin views a window draws (with the `view` capability): every component, on every surface. */
export const VIEW: ViewCaps = { components: [...COMPONENT_NAMES], surfaces: ["segment", "decoration", "row", "split", "float", "screen"], anim: true, color: "truecolor" }

/** The longest text field the server takes. */
const MAX_TEXT = 64

/** One id for this process, kept across its reconnects. */
const INSTANCE = randomBytes(8).toString("hex")

/** `text` without control characters, cut to what the server takes. */
export function clip(text: string): string {
  return [...text.replace(/[\u0000-\u001f\u007f-\u009f]/g, "")].slice(0, MAX_TEXT).join("")
}

const OS: Record<string, string> = { win32: "windows", darwin: "macos", linux: "linux" }
const ARCH: Record<string, string> = { x64: "x86_64", arm64: "aarch64", ia32: "x86" }

/** The terminal, as its environment names it. */
export function terminal(env: NodeJS.ProcessEnv = process.env): string | undefined {
  if (env.WT_SESSION) return "windows-terminal"
  const name = env.TERM_PROGRAM || env.TERM
  return name ? clip(name) : undefined
}

export function platform(env: NodeJS.ProcessEnv = process.env): Platform {
  const bun = (process.versions as Record<string, string | undefined>).bun
  const runtime = bun ? `bun ${bun}` : `node ${process.versions.node}`
  const term = terminal(env)
  return {
    os: OS[process.platform] ?? clip(process.platform),
    arch: ARCH[process.arch] ?? clip(process.arch),
    runtime: clip(runtime),
    ...(term ? { terminal: term } : {}),
  }
}

/** `dev main@abc1234` in a window `h7 dev` started, for the server's log and `h7 debug clients`. */
export function devDeclared(env: NodeJS.ProcessEnv = process.env): string | undefined {
  return env.H7_DEV === "1" ? clip(env.H7_DEV_LABEL || "dev") || "dev" : undefined
}

/** This process as a client of `kind`. A window draws plugin views; `h7 stop` does not. */
export function declaration(kind: ClientKind, version: string): ClientDeclaration {
  const label = devDeclared()
  const window = kind !== "cli"
  return {
    kind,
    name: kind === "cli" ? "h7-stop" : "h7-tui",
    version: clip(version) || "dev",
    platform: platform(),
    caps: window ? [...CAPS, "view"] : CAPS,
    instance: INSTANCE,
    pid: process.pid,
    ...(label ? { label } : {}),
    ...(window ? { view: VIEW } : {}),
  }
}
