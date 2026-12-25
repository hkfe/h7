// Schema evolution in protobuf-es, driven by tests/evolution.rs. Reads a job
// (two FileDescriptorSets per case, and Rust-encoded payloads of the newer
// and the older version), checks each payload both ways, and writes back the
// re-encoding Rust checks:
//
// (a) new writer, old reader: Rust's v2 bytes and TS's own v2 re-encoding,
//     read by TS v1: fields both know are equal (enum numbers included, so
//     (d) an enum number v1 does not declare stays that number), fields only
//     v2 knows are v1's unknown fields, fields only v1 knows are unset, and
//     TS v1's re-encoding read by TS v2 gives the same bytes as the original.
// (b) old writer, new reader: the same with the versions swapped.
// The answer for each payload is TS's re-encoding of Rust's bytes by the
// reader version; Rust reads it with the writer version.
//
// Usage: node evolve.ts <job.json> <out.json>
import { readFileSync, writeFileSync } from "node:fs";
import { createFileRegistry, fromBinary, isFieldSet, toBinary } from "@bufbuild/protobuf";
import type { DescField, DescMessage, Message } from "@bufbuild/protobuf";
import { FileDescriptorSetSchema } from "@bufbuild/protobuf/wkt";

type Payload = { bytes: string; unknown: number[] };
type JobMessage = { name: string; new: Payload[]; old: Payload[] };
type JobCase = { id: string; v1: string; v2: string; messages: JobMessage[] };
type Answer = { err: string | null; reencoded: string };

const unhex = (s: string): Uint8Array => Uint8Array.from(Buffer.from(s, "hex"));
const hex = (b: Uint8Array): string => Buffer.from(b).toString("hex");

function registry(fds: string) {
  return createFileRegistry(fromBinary(FileDescriptorSetSchema, unhex(fds)));
}

function message(reg: ReturnType<typeof registry>, name: string): DescMessage {
  const d = reg.getMessage(name);
  if (d === undefined) {
    throw new Error(`${name} is not in the descriptor set`);
  }
  return d;
}

// Field values by local name; protobuf-es messages are plain objects.
function get(m: Message, f: DescField): unknown {
  return (m as unknown as Record<string, unknown>)[f.localName];
}

function sameScalar(a: unknown, b: unknown): boolean {
  if (a instanceof Uint8Array && b instanceof Uint8Array) {
    return a.length === b.length && a.every((x, i) => x === b[i]);
  }
  // Object.is: NaN is NaN, and -0 is not 0.
  return Object.is(a, b);
}

function sameValue(wv: unknown, rv: unknown, wd: DescMessage | undefined, rd: DescMessage | undefined, at: string): void {
  if (wd !== undefined && rd !== undefined) {
    view(wv as Message, wd, rv as Message, rd, at);
  } else if (!sameScalar(wv, rv)) {
    throw new Error(`${at}: the writer sent ${String(wv)}, the reader has ${String(rv)}`);
  }
}

function messageOf(f: DescField): DescMessage | undefined {
  switch (f.fieldKind) {
    case "message":
      return f.message;
    case "list":
      return f.listKind === "message" ? f.message : undefined;
    case "map":
      return f.mapKind === "message" ? f.message : undefined;
    default:
      return undefined;
  }
}

// The reader's view of the writer's message (both decoded from the same bytes).
function view(w: Message, wd: DescMessage, r: Message, rd: DescMessage, at: string): void {
  for (const rf of rd.fields) {
    const here = `${at}.${rf.name}`;
    const wf = wd.fields.find((f) => f.number === rf.number);
    if (wf === undefined) {
      if (isFieldSet(r, rf)) {
        throw new Error(`${here}: the writer does not have it, yet it is set`);
      }
      continue;
    }
    const wm = messageOf(wf);
    const rm = messageOf(rf);
    if (rf.fieldKind === "list") {
      const a = get(w, wf) as unknown[];
      const b = get(r, rf) as unknown[];
      if (a.length !== b.length) {
        throw new Error(`${here}: ${a.length} items became ${b.length}`);
      }
      a.forEach((x, i) => sameValue(x, b[i], wm, rm, `${here}[${i}]`));
    } else if (rf.fieldKind === "map") {
      const a = get(w, wf) as Record<string, unknown>;
      const b = get(r, rf) as Record<string, unknown>;
      const ka = Object.keys(a).sort();
      const kb = Object.keys(b).sort();
      if (ka.join("\u0001") !== kb.join("\u0001")) {
        throw new Error(`${here}: keys ${JSON.stringify(ka)} became ${JSON.stringify(kb)}`);
      }
      for (const k of ka) {
        sameValue(a[k], b[k], wm, rm, `${here}[${JSON.stringify(k)}]`);
      }
    } else if (rf.fieldKind === "message") {
      const a = get(w, wf);
      const b = get(r, rf);
      if ((a === undefined) !== (b === undefined)) {
        throw new Error(`${here}: presence changed`);
      }
      if (a !== undefined && wm !== undefined && rm !== undefined) {
        view(a as Message, wm, b as Message, rm, here);
      }
    } else {
      if (isFieldSet(w, wf) !== isFieldSet(r, rf) && wf.presence === rf.presence) {
        throw new Error(`${here}: presence changed`);
      }
      sameValue(get(w, wf), get(r, rf), undefined, undefined, here);
    }
  }
  const expect = new Set(wd.fields.filter((f) => !rd.fields.some((g) => g.number === f.number) && isFieldSet(w, f)).map((f) => f.number));
  const got = new Set((r.$unknown ?? []).map((u) => u.no));
  const e = [...expect].sort((x, y) => x - y).join(",");
  const g = [...got].sort((x, y) => x - y).join(",");
  if (e !== g) {
    throw new Error(`${at}: unknown fields [${g}], but the writer sent [${e}] that the reader does not know`);
  }
}

function sameBytes(a: Uint8Array, b: Uint8Array): boolean {
  return a.length === b.length && a.every((x, i) => x === b[i]);
}

// One payload: `bytes` written by version `wd`, read by version `rd`.
function check(p: Payload, wd: DescMessage, rd: DescMessage): Answer {
  const bytes = unhex(p.bytes);
  try {
    const w = fromBinary(wd, bytes);
    // The Rust writer's bytes, and TS's own writer's re-encoding of them.
    for (const [who, src] of [["Rust", bytes], ["TS", toBinary(wd, w)]] as const) {
      const r = fromBinary(rd, src);
      const top = [...new Set((r.$unknown ?? []).map((u) => u.no))].sort((x, y) => x - y);
      if (top.join(",") !== [...p.unknown].sort((x, y) => x - y).join(",")) {
        throw new Error(`${who} writer: TS reader's unknown fields [${top}] are not Rust's [${p.unknown}]`);
      }
      view(w, wd, r, rd, `${who} writer`);
      const back = fromBinary(wd, toBinary(rd, r));
      if (!sameBytes(toBinary(wd, back), toBinary(wd, w))) {
        throw new Error(`${who} writer: the reader's re-encoding does not give the message back`);
      }
    }
    return { err: null, reencoded: hex(toBinary(rd, fromBinary(rd, bytes))) };
  } catch (e) {
    return { err: e instanceof Error ? e.message : String(e), reencoded: "" };
  }
}

const [jobPath, outPath] = process.argv.slice(2);
const job = JSON.parse(readFileSync(jobPath, "utf8")) as { cases: JobCase[] };
const cases = job.cases.map((c) => {
  const r1 = registry(c.v1);
  const r2 = registry(c.v2);
  return {
    id: c.id,
    messages: c.messages.map((m) => {
      const d1 = message(r1, m.name);
      const d2 = message(r2, m.name);
      return {
        new: m.new.map((p) => check(p, d2, d1)),
        old: m.old.map((p) => check(p, d1, d2)),
      };
    }),
  };
});
writeFileSync(outPath, JSON.stringify({ cases }));
