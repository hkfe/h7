import { test } from "node:test";
import assert from "node:assert/strict";
import { create, fromBinary, toBinary } from "@bufbuild/protobuf";
import type { Transport } from "./transport.js";
import { CODES, Codes } from "./errors.js";
import { KINDS } from "./kinds.js";
import { NODES, SampleClient, decodePhase } from "./sample.js";
import * as pb from "./pb/h7/svc/sample_pb.js";

function fake(): { t: Transport; seen: string[] } {
  const seen: string[] = [];
  const t: Transport = {
    async call(service, method, request) {
      seen.push(`${service}.${method}`);
      const req = fromBinary(pb.GetRequestSchema, request);
      return toBinary(pb.GetReplySchema, create(pb.GetReplySchema, { item: { id: req.id, tags: ["x"] } }));
    },
    async *stream(service, method) {
      seen.push(`${service}.${method}`);
      for (const id of ["a", "b"]) {
        yield toBinary(pb.WatchReplySchema, create(pb.WatchReplySchema, { item: { id } }));
      }
    },
    subscribe(service, event, fn) {
      seen.push(`${service}.${event}`);
      fn(toBinary(pb.RenamedEventSchema, create(pb.RenamedEventSchema, { id: "a", title: "b" })));
      return () => {};
    },
    fire(service, remote, _payload, unreliable) {
      seen.push(`${service}.${remote}:${unreliable}`);
    },
    async invoke(service, remote) {
      seen.push(`${service}.${remote}`);
      return toBinary(pb.MeasureRemoteReplySchema, create(pb.MeasureRemoteReplySchema, { width: 7 }));
    },
    listen(service, remote) {
      seen.push(`${service}.${remote}`);
      return () => {};
    },
  };
  return { t, seen };
}

test("calls, streams, events and remotes go through the transport", async () => {
  const { t, seen } = fake();
  const client = new SampleClient(t);
  const reply = await client.get({ id: "a" });
  assert.equal(reply.item?.id, "a");
  assert.deepEqual(reply.item?.tags, ["x"]);
  const ids: string[] = [];
  for await (const r of client.watch({})) {
    ids.push(r.item?.id ?? "");
  }
  assert.deepEqual(ids, ["a", "b"]);
  let title = "";
  client.onRenamed((e) => {
    title = e.title;
  });
  assert.equal(title, "b");
  client.fireTyping({ thread: "h7://you/laptop/thread/1" });
  assert.equal((await client.invokeMeasure({ text: "hi" })).width, 7);
  client.listenFlash(() => {});
  assert.deepEqual(seen, ["sample.get", "sample.watch", "sample.renamed", "sample.typing:true", "sample.measure", "sample.flash"]);
});

test("errors and nodes are typed tables", () => {
  assert.equal(CODES["h7/sample_missing"].next, "list items with Sample:Watch");
  assert.equal(CODES[Codes.SAMPLE_MISSING].class, "state");
  assert.deepEqual(NODES.Board.children, ["Card"]);
});

test("enum decoders give names and warn on values they do not know", () => {
  const seen: unknown[] = [];
  const warnings = { warn: (w: unknown) => void seen.push(w) };
  assert.equal(decodePhase(pb.Phase.RUNNING, warnings), "running");
  assert.equal(decodePhase("done", warnings), "done");
  assert.equal(decodePhase(undefined, warnings), "unknown");
  assert.equal(decodePhase(9, warnings, "h7://you/laptop/sample/1"), "unknown");
  assert.deepEqual(seen, [{ kind: "unknown_enum", address: "h7://you/laptop/sample/1", detail: "Phase:9" }]);
});

test("KINDS decode a logged event's payload and give its summary", () => {
  const spec = KINDS["sample.renamed"];
  const payload = toBinary(pb.RenamedEventSchema, create(pb.RenamedEventSchema, { id: "a", title: "b" }));
  assert.equal(fromBinary(spec.schema, payload).title, "b");
  assert.equal(spec.summary, "An item was renamed: {id}, {title}");
});
