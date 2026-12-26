#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use h7_services_gen::emit::proto;

#[test]
fn sample_protos_match_golden() {
    for f in proto::emit(&common::sample_ir()) {
        common::golden(&format!("golden/{}", f.path), &f.contents);
    }
}

#[test]
fn sample_protos_compile_with_protox() {
    let dir = tempfile::tempdir().unwrap();
    let mut names = Vec::new();
    for f in proto::emit(&common::sample_ir()) {
        let rel = f.path.strip_prefix("proto/").unwrap().to_string();
        let p = dir.path().join(&rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, &f.contents).unwrap();
        names.push(rel);
    }
    let fds = protox::compile(&names, [dir.path()]).unwrap();
    let sample = fds
        .file
        .iter()
        .find(|f| f.package() == "h7.svc.sample")
        .unwrap();
    let item = sample
        .message_type
        .iter()
        .find(|m| m.name() == "Item")
        .unwrap();
    assert_eq!(item.field.len(), 16);
    assert!(
        item.field
            .iter()
            .find(|f| f.name() == "note")
            .unwrap()
            .proto3_optional()
    );
    let svc = &sample.service[0];
    assert_eq!(svc.name(), "Sample");
    assert_eq!(svc.method.len(), 4);
    assert!(
        svc.method
            .iter()
            .find(|m| m.name() == "Watch")
            .unwrap()
            .server_streaming()
    );
    let common = fds
        .file
        .iter()
        .find(|f| f.package() == "h7.svc.common")
        .unwrap();
    let names: Vec<_> = common.message_type.iter().map(|m| m.name()).collect();
    assert_eq!(
        names,
        ["ServiceError", "Call", "Reply", "StreamClose", "Event"]
    );
}

#[test]
fn the_payload_framing_is_numbered_as_frozen() {
    let text = proto::common();
    assert!(text.contains("message Call {\n  oneof target {\n"));
    assert!(text.contains("    string method = 1;\n"));
    assert!(text.contains("    string remote = 3;\n"));
    assert!(text.contains("  bytes args = 2;\n"));
    assert!(text.contains("message Reply {\n  oneof result {\n"));
    assert!(
        text.contains("    bytes ok = 1;\n    // The call failed.\n    ServiceError error = 2;\n")
    );
    assert!(text.contains(
        "message StreamClose {\n  // Unset when the stream ended cleanly.\n  ServiceError error = 1;\n  // What the whole stream carried, as h7_warden::Taint bits.\n  uint32 taint = 2;\n}\n"
    ));
    assert!(text.contains(
        "    ServiceError error = 2;\n  }\n  // What the answer carries, as h7_warden::Taint bits (spec 8; 0 is clean).\n  uint32 taint = 3;\n}\n"
    ));
    assert!(text.contains("message Event {\n  oneof name {\n"));
    assert!(text.contains("    string event = 1;\n"));
    assert!(text.contains("  bytes body = 2;\n"));
}

#[test]
fn cross_service_types_are_imported() {
    let ir = common::sample_ir();
    let text = proto::service(&ir, ir.service("sample").unwrap());
    assert!(text.contains("import \"h7/svc/other.proto\";\n"));
    assert!(text.contains("  h7.svc.other.Blob blob = 15;\n"));
    assert!(text.contains("  optional string note = 12;\n"));
    assert!(text.contains("  map<string, string> labels = 14;\n"));
    assert!(text.contains("  repeated Item children = 16;\n"));
    assert!(text.contains("  PHASE_UNSPECIFIED = 0;\n  PHASE_IDLE = 1;\n"));
    assert!(text.contains("  rpc Watch(WatchRequest) returns (stream WatchReply);\n"));
    assert!(text.contains("  string key = 1; // secret\n"));
}

#[test]
fn retired_numbers_are_reserved() {
    let mut ir = common::sample_ir();
    let i = ir.services.iter().position(|s| s.key == "sample").unwrap();
    ir.services[i].messages[0].reserved = vec![17, 20];
    ir.services[i].enums[0].reserved = vec![4];
    let text = proto::service(&ir, &ir.services[i]);
    assert!(text.contains("  reserved 17, 20;\n"));
    assert!(text.contains("  reserved 4;\n"));
}

#[test]
fn reserved_lines_land_inside_their_message_and_enum() {
    let mut ir = common::sample_ir();
    let i = ir.services.iter().position(|s| s.key == "sample").unwrap();
    ir.services[i].messages[0].reserved = vec![17, 20];
    ir.services[i].enums[0].reserved = vec![4];
    let text = proto::service(&ir, &ir.services[i]);
    assert!(text.contains("  repeated Item children = 16;\n  reserved 17, 20;\n}\n"));
    assert!(text.contains("  PHASE_DONE = 3;\n  reserved 4;\n}\n"));
}

#[test]
fn blank_doc_lines_and_empty_service_docs_leave_no_trailing_space() {
    let mut ir = common::sample_ir();
    let i = ir.services.iter().position(|s| s.key == "sample").unwrap();
    ir.services[i].doc = String::new();
    ir.services[i].messages[0].doc = "First paragraph.\n\nSecond paragraph.".to_string();
    let text = proto::service(&ir, &ir.services[i]);
    assert!(text.contains("// First paragraph.\n//\n// Second paragraph.\n"));
    let name = &ir.services[i].name;
    let version = &ir.services[i].version;
    assert!(text.contains(&format!("// {name} {version}\n")));
    for line in text.lines() {
        assert!(!line.ends_with(' '), "trailing space in {line:?}");
    }
}
