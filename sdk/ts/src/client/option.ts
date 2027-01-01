// Option and Command decoding (client parity design sections 1 and 4). The
// catalog writes each list item either as encoded bytes or as a dict keyed by
// the schema's field names; both read the same. Nothing here throws: an item
// that cannot be read is skipped with a `bad_value` warning, an Option kind
// this client does not know is kept as kind `unknown` with a warning, and a
// value that is not one of an Option's choices is kept with a warning.

import { create, fromBinary } from "@bufbuild/protobuf"

import {
  ArgKind,
  ArgKindSchema,
  type Choice,
  ChoiceSchema,
  type Command,
  type CommandArg,
  CommandArgSchema,
  CommandSchema,
  type Option,
  OptionKind,
  OptionKindSchema,
  OptionSchema,
} from "../gen/pb/h7/svc/catalog_pb.js"
import type { Prop } from "./tolerant.js"
import { bool, field, list, str } from "./tolerant.js"
import type { Warnings } from "./warnings.js"

/** An Option as the client sees it: the generated Option, with `unknown` for a kind this client does not know. */
export type DecodedOption = Omit<Option, "kind"> & { readonly kind: OptionKind | "unknown" }

const KNOWN_KINDS: ReadonlyMap<number, OptionKind> = new Map(
  OptionKindSchema.values.filter((v) => v.number !== OptionKind.UNSPECIFIED).map((v) => [v.number, v.number as OptionKind]),
)

/** A kind as a number or as its enum name (the schema's `choice` or the proto's `OPTION_KIND_CHOICE`), any case. */
function kindNumber(p: Prop | undefined): number | undefined {
  if (typeof p === "number") return p
  if (typeof p === "bigint") return undefined
  if (typeof p !== "string") return undefined
  const want = p.toUpperCase()
  return OptionKindSchema.values.find((v) => v.name === want || v.localName === want)?.number
}

/** The identifier to report for a kind that is not known: its name or number as sent. */
function kindDetail(raw: Prop | undefined, n: number | undefined): string {
  if (typeof raw === "string") return raw
  if (n !== undefined) return OptionKindSchema.values.find((v) => v.number === n)?.name ?? String(n)
  return typeof raw === "number" || typeof raw === "bigint" ? String(raw) : "(none)"
}

function isDict(p: Prop): boolean {
  return typeof p === "object" && p !== null && !Array.isArray(p) && !(p instanceof Uint8Array)
}

function optStr(d: Prop, key: string): string | undefined {
  const v = field(d, key)
  return typeof v === "string" ? v : undefined
}

function choiceFrom(p: Prop): Choice | undefined {
  if (p instanceof Uint8Array) {
    try {
      return fromBinary(ChoiceSchema, p)
    } catch {
      return undefined
    }
  }
  if (!isDict(p)) return undefined
  return create(ChoiceSchema, { value: str(field(p, "value")), label: str(field(p, "label")), help: str(field(p, "help")) })
}

function badValue(warnings: Warnings | undefined, address: string | undefined, detail: string): undefined {
  warnings?.warn({ kind: "bad_value", ...(address === undefined ? {} : { address }), detail })
  return undefined
}

/**
 * Raise `unknown_choice` when a choice Option's value is not one of its
 * choices. The value is kept as sent: the server decides what it means.
 */
export function checkChoice(o: DecodedOption, warnings?: Warnings, address?: string): void {
  if (o.kind !== OptionKind.CHOICE || o.value === undefined || o.value === "") return
  // A list's items are each a choice.
  const items = o.list ? o.value.split("\n") : [o.value]
  if (items.every((v) => o.choices.some((c) => c.value === v))) return
  warnings?.warn({ kind: "unknown_choice", ...(address === undefined ? {} : { address }), detail: `${o.id}=${o.value}` })
}

/**
 * Decode one Option list item: encoded bytes, or a dict with the schema's
 * field names. Returns undefined (and raises `bad_value`) for an item that is
 * neither, does not decode, or is a dict with no string `id`.
 */
export function decodeOption(item: Prop, warnings?: Warnings, address?: string): DecodedOption | undefined {
  let base: Option
  let rawKind: Prop | undefined
  if (item instanceof Uint8Array) {
    try {
      base = fromBinary(OptionSchema, item)
    } catch {
      return badValue(warnings, address, "Option")
    }
    rawKind = base.kind
  } else if (isDict(item) && typeof field(item, "id") === "string") {
    rawKind = field(item, "kind")
    const value = optStr(item, "value")
    const dflt = optStr(item, "default")
    const reason = optStr(item, "reason")
    const isList = field(item, "list")
    const secret = field(item, "secret")
    base = create(OptionSchema, {
      id: str(field(item, "id")),
      label: str(field(item, "label")),
      help: str(field(item, "help")),
      choices: list(field(item, "choices")).flatMap((c) => choiceFrom(c) ?? []),
      enabled: bool(field(item, "enabled")),
      source: str(field(item, "source")),
      ...(value === undefined ? {} : { value }),
      ...(dflt === undefined ? {} : { default: dflt }),
      ...(reason === undefined ? {} : { reason }),
      ...(typeof isList === "boolean" ? { list: isList } : {}),
      ...(typeof secret === "boolean" ? { secret } : {}),
    })
  } else {
    return badValue(warnings, address, "Option")
  }
  const n = kindNumber(rawKind)
  const known = n === undefined ? undefined : KNOWN_KINDS.get(n)
  if (known === undefined) {
    warnings?.warn({ kind: "unknown_option_kind", ...(address === undefined ? {} : { address }), detail: kindDetail(rawKind, n) })
  }
  const option: DecodedOption = { ...base, kind: known ?? "unknown" }
  checkChoice(option, warnings, address)
  return option
}

/** Decode one Command list item: encoded bytes, or a dict with the schema's field names (`args_hint`). */
export function decodeCommand(item: Prop, warnings?: Warnings, address?: string): Command | undefined {
  if (item instanceof Uint8Array) {
    try {
      return fromBinary(CommandSchema, item)
    } catch {
      return badValue(warnings, address, "Command")
    }
  }
  if (!isDict(item) || typeof field(item, "name") !== "string") return badValue(warnings, address, "Command")
  return create(CommandSchema, {
    name: str(field(item, "name")),
    description: str(field(item, "description")),
    argsHint: str(field(item, "args_hint")),
    source: str(field(item, "source")),
    ...optFields(item, { usage: "usage", argOption: "arg_option", shadowedBy: "shadowed_by", category: "category" }, "string"),
    ...optFields(item, { needsThread: "needs_thread", takesArgs: "takes_args", hidden: "hidden" }, "boolean"),
    aliases: list(field(item, "aliases")).filter((a): a is string => typeof a === "string"),
    args: list(field(item, "args")).flatMap((a) => argFrom(a) ?? []),
  })
}

/** One CommandArg: encoded bytes, or a dict with the schema's field names. A kind this client does not know reads as text. */
function argFrom(p: Prop): CommandArg | undefined {
  if (p instanceof Uint8Array) {
    try {
      return fromBinary(CommandArgSchema, p)
    } catch {
      return undefined
    }
  }
  if (!isDict(p) || typeof field(p, "name") !== "string") return undefined
  const raw = field(p, "kind")
  const want = typeof raw === "string" ? raw.toUpperCase() : undefined
  const n = typeof raw === "number" ? raw : ArgKindSchema.values.find((v) => v.name === want || v.localName === want)?.number
  return create(CommandArgSchema, {
    name: str(field(p, "name")),
    kind: n !== undefined && ArgKindSchema.values.some((v) => v.number === n && n !== ArgKind.UNSPECIFIED) ? (n as ArgKind) : ArgKind.TEXT,
    doc: str(field(p, "doc")),
    ...optFields(p, { required: "required", complete: "complete" }, "boolean"),
  })
}

/** The fields of `d` named in `names` (generated name to schema name) that hold a `type`; unset ones are left out. */
function optFields(d: Prop, names: Record<string, string>, type: "string" | "boolean"): Record<string, string | boolean> {
  const out: Record<string, string | boolean> = {}
  for (const [to, from] of Object.entries(names)) {
    const v = field(d, from)
    if (typeof v === type) out[to] = v as string | boolean
  }
  return out
}

/** Decode a whole Option list prop in server order, skipping items that cannot be read. */
export function decodeOptions(p: Prop | undefined, warnings?: Warnings, address?: string): DecodedOption[] {
  return list(p).flatMap((item) => decodeOption(item, warnings, address) ?? [])
}

/** Decode a whole Command list prop in server order, skipping items that cannot be read. */
export function decodeCommands(p: Prop | undefined, warnings?: Warnings, address?: string): Command[] {
  return list(p).flatMap((item) => decodeCommand(item, warnings, address) ?? [])
}
