#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use h7_services_gen::emit::ts;

fn file(files: &[h7_services_gen::emit::OutFile], path: &str) -> String {
    files
        .iter()
        .find(|f| f.path == path)
        .unwrap()
        .contents
        .clone()
}

#[test]
fn sample_ts_matches_golden() {
    for f in ts::emit(&common::sample_ir()) {
        common::golden(&format!("golden/{}", f.path), &f.contents);
    }
}

#[test]
fn clients_cover_calls_events_remotes_and_nodes() {
    let files = ts::emit(&common::sample_ir());
    let paths: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "ts/transport.ts",
            "ts/errors.ts",
            "ts/actions.ts",
            "ts/capabilities.ts",
            "ts/sample.ts",
            "ts/index.ts"
        ]
    );
    let s = file(&files, "ts/sample.ts");
    assert!(s.contains("import * as pb from \"./pb/h7/svc/sample_pb.js\";\n"));
    assert!(s.contains("export const SERVICE = \"sample\";\n"));
    assert!(s.contains("  async get(request: MessageInitShape<typeof pb.GetRequestSchema>): Promise<pb.GetReply> {\n"));
    assert!(s.contains("    const reply = await this.transport.call(SERVICE, \"get\", toBinary(pb.GetRequestSchema, create(pb.GetRequestSchema, request)));\n"));
    assert!(s.contains("  async *watch(request: MessageInitShape<typeof pb.WatchRequestSchema>): AsyncIterable<pb.WatchReply> {\n"));
    assert!(s.contains("  async setKey(request: MessageInitShape<typeof pb.SetKeyRequestSchema>): Promise<pb.SetKeyReply> {\n"));
    assert!(s.contains("  onRenamed(fn: (event: pb.RenamedEvent) => void): () => void {\n"));
    assert!(!s.contains("KeyRotated"));
    assert!(
        s.contains("  fireTyping(args: MessageInitShape<typeof pb.TypingRemoteSchema>): void {\n")
    );
    assert!(s.contains("create(pb.TypingRemoteSchema, args)), true);\n"));
    assert!(s.contains("  listenFlash(fn: (args: pb.FlashRemote) => void): () => void {\n"));
    assert!(s.contains("  firePing(") && s.contains("  listenPing("));
    assert!(!s.contains("  fireFlash(") && !s.contains("  listenTyping("));
    assert!(s.contains("  async invokeMeasure(args: MessageInitShape<typeof pb.MeasureRemoteSchema>): Promise<pb.MeasureRemoteReply> {\n"));
    assert!(s.contains("  Board: { path: \"sample/{id}\", children: [\"Card\"] },\n"));
    assert!(s.contains("export type BoardView = pb.BoardView;\nexport const BoardViewSchema = pb.BoardViewSchema;\n"));
    assert!(!s.contains("VaultView") && !s.contains("Vault:") && !s.contains("\"Vault\""));
    let index = file(&files, "ts/index.ts");
    assert!(index.contains("export * as sample from \"./sample.js\";\n"));
    assert!(!index.contains("other"));
    let errors = file(&files, "ts/errors.ts");
    assert!(errors.contains("  \"h7/sample_missing\": { message: \"no item {id}\", next: \"list items with Sample:Watch\" },\n"));
    assert!(errors.contains("  \"h7/busy\": {"));
    assert!(errors.contains("export type ErrorCode = keyof typeof ERRORS;\n"));
}

#[test]
fn server_only_children_never_reach_the_client() {
    let mut ir = common::sample_ir();
    let sample = ir.services.iter_mut().find(|s| s.key == "sample").unwrap();
    let board = sample.nodes.iter_mut().find(|n| n.name == "Board").unwrap();
    board.children.push("Vault".to_string());
    let s = file(&ts::emit(&ir), "ts/sample.ts");
    assert!(s.contains("  Board: { path: \"sample/{id}\", children: [\"Card\"] },\n"));
    assert!(!s.contains("\"Vault\""));
}

#[test]
fn service_keys_never_clobber_sdk_files_or_index_names() {
    let mut ir = common::sample_ir();
    let sample = ir
        .services
        .iter()
        .find(|s| s.key == "sample")
        .unwrap()
        .clone();
    for key in ["transport", "errors", "index", "default", "get2", "get_2"] {
        let mut s = sample.clone();
        s.key = key.to_string();
        ir.services.push(s);
    }
    let files = ts::emit(&ir);
    let mut paths: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
    let n = paths.len();
    paths.sort();
    paths.dedup();
    assert_eq!(paths.len(), n, "duplicate output paths: {paths:?}");
    assert!(file(&files, "ts/transport.ts").contains("export interface Transport {"));
    assert!(file(&files, "ts/errors.ts").contains("export const ERRORS = {"));
    assert!(
        file(&files, "ts/transport.svc.ts").contains("export const SERVICE = \"transport\";\n")
    );
    assert!(file(&files, "ts/errors.svc.ts").contains("export const SERVICE = \"errors\";\n"));
    assert!(file(&files, "ts/index.svc.ts").contains("export const SERVICE = \"index\";\n"));
    let index = file(&files, "ts/index.ts");
    for line in [
        "export * from \"./transport.js\";\n",
        "export * as transport from \"./transport.svc.js\";\n",
        "export * as errors from \"./errors.svc.js\";\n",
        "export * as index from \"./index.svc.js\";\n",
        "export * as default_ from \"./default.js\";\n",
        "export * as get2 from \"./get2.js\";\n",
        "export * as get2_ from \"./get_2.js\";\n",
    ] {
        assert!(index.contains(line), "missing {line:?} in\n{index}");
    }
    assert!(!index.contains("export * as default "));
}

#[test]
fn docs_carry_every_grant_fact_for_calls_and_remotes() {
    let s = file(&ts::emit(&common::sample_ir()), "ts/sample.ts");
    assert!(s.contains("Needs `sample:write`, workspace write. Errors:"));
    assert!(s.contains("Needs `sample:secrets`, workspace read, isolation up to I1. */"));
    assert!(s.contains("Needs `sample:watch`, tokens, wall clock, spawns. */"));
    assert!(s.contains("Needs `sample:measure`. */\n  async invokeMeasure("));
}
