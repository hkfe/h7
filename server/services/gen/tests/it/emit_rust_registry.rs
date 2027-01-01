#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use h7_services_gen::emit::rust_registry;
use h7_services_gen::fmt::format_rust;

#[test]
fn the_registry_lists_permissions_secrets_and_errors() {
    let src = rust_registry::emit(&common::sample_ir());
    format_rust(&src).unwrap();
    for module in [
        "pub mod rt {\n    //! What the generated code needs at run time.\n",
        "pub mod registry {\n    //! The only permission list (spec 9.1): what each call and remote needs,\n",
        "pub mod errors {\n    //! Each service's typed errors (spec 10.2), declared in the schema.\n",
    ] {
        assert!(src.contains(module), "missing {module:?}");
    }
    assert!(src.contains("pub static SAMPLE_RENAME: MethodInfo = MethodInfo { service: \"sample\", method: \"rename\", requires: Requires { tool: \"sample:write\", workspace: Workspace::Write, tokens: false, wall_clock: false, spawns: false, isolation: Isolation::I4 }, errors: &[\"h7/sample_missing\", \"h7/conflict\"], stream: false, vault: false, request: \"h7.svc.sample.RenameRequest\", reply: \"h7.svc.sample.RenameReply\", status: Status::Served, level: Level::Stable, internal_for: &[], since: None, deprecated: None };"));
    assert!(src.contains("requires: Requires { tool: \"sample:secrets\", workspace: Workspace::Read, tokens: false, wall_clock: false, spawns: false, isolation: Isolation::I1 }, errors: &[], stream: false, vault: true,"));
    assert!(src.contains("pub static METHODS: &[&MethodInfo] = &[&SAMPLE_GET, &SAMPLE_RENAME, &SAMPLE_SET_KEY, &SAMPLE_WATCH];"));
    assert!(src.contains("pub static SAMPLE_EVENT_KEY_ROTATED: EventInfo = EventInfo { service: \"sample\", event: \"key_rotated\", visibility: Visibility::ServerOnly, log: false, log_kind: None, message: \"h7.svc.sample.KeyRotatedEvent\", level: Level::Stable, internal_for: &[], since: None, deprecated: None };"));
    assert!(src.contains("pub static SAMPLE_EVENT_RENAMED: EventInfo = EventInfo { service: \"sample\", event: \"renamed\", visibility: Visibility::Replicated, log: true, log_kind: Some(\"sample.renamed\"), message: \"h7.svc.sample.RenamedEvent\", level: Level::Stable, internal_for: &[], since: None, deprecated: None };"));
    assert!(src.contains("    pub static KINDS: &[KindInfo] = &[\n        KindInfo { kind: \"sample.renamed\", service: \"sample\", event: \"renamed\", message: \"h7.svc.sample.RenamedEvent\", summary: \"An item was renamed: {id}, {title}\", visibility: Visibility::Replicated },\n    ];\n"));
    assert!(src.contains("    pub fn kind(kind: &str) -> Option<&'static KindInfo> {\n"));
    assert!(src.contains("rate: Rate { count: 20, per: Per::Second }, coalesce: Some(Coalesce::Latest), args: \"h7.svc.sample.TypingRemote\", reply: None };"));
    assert!(src.contains("pub static SAMPLE_NODE_BOARD: NodeInfo = NodeInfo { service: \"sample\", node: \"Board\", path: \"sample/{id}\", visibility: Visibility::Replicated, children: &[\"Card\"], message: \"h7.svc.sample.BoardNode\", view: Some(\"h7.svc.sample.BoardView\") };"));
    assert!(src.contains("        (\"h7.svc.sample.SetKeyRequest\", \"key\"),\n"));
    assert!(!src.contains("(\"h7.svc.sample.VaultNode\""));
    assert!(src.contains("        ErrorInfo { code: \"h7/bad_argument\", message: \"a Luau argument has the wrong type\", next: \"update the client or plugin that sent it, or tell its author\", service: None },\n"));
    assert!(src.contains("        ErrorInfo { code: \"h7/busy\", message: \"the actor is busy\", next: \"it retries by itself after the wait it was given\", service: None },\n"));
    assert!(src.contains("        ErrorInfo { code: \"h7/sample_missing\", message: \"no item {id}\", next: \"list items with Sample:Watch\", service: Some(\"sample\") },\n"));
}

#[test]
fn errors_are_typed() {
    let src = rust_registry::emit(&common::sample_ir());
    assert!(src.contains("    pub enum SampleError {\n"));
    assert!(src.contains("        #[error(\"no item {id}\")]\n        #[diagnostic(code(\"h7/sample_missing\"), help(\"list items with Sample:Watch\"))]\n        SampleMissing { id: String },\n"));
    assert!(src.contains("        #[error(\"it changed while you edited it\")]\n        #[diagnostic(code(\"h7/conflict\"), help(\"reload it and try again\"))]\n        Conflict,\n"));
    assert!(src.contains(
        "let details = prost::Message::encode_to_vec(&pb::sample::SampleMissingDetails { id });"
    ));
    assert!(src.contains("SampleError::Conflict => rt::ServiceError::new(\"h7/conflict\", \"it changed while you edited it\", \"reload it and try again\"),"));
    assert!(src.contains("        pub fn with_cause(self, cause: impl Into<String>) -> Self {\n            Self::Other(rt::ServiceError::from(self).with_cause(cause))\n        }\n"));
    assert!(
        !src.contains("OtherError"),
        "a service without calls has no error enum"
    );
}

#[test]
fn with_codes_the_typed_errors_name_each_code_by_its_constant() {
    let src = rust_registry::emit_with(&common::sample_ir(), true);
    format_rust(&src).unwrap();
    assert!(
        src.contains("                Self::Conflict => h7_errors::codes::CONFLICT.as_str(),\n")
    );
    assert!(src.contains("SampleError::Conflict => rt::ServiceError::new(h7_errors::codes::CONFLICT.as_str(), \"it changed while you edited it\", \"reload it and try again\"),"));
    assert!(
        src.contains("..rt::ServiceError::new(h7_errors::codes::SAMPLE_MISSING.as_str(), message,")
    );
    // The miette code stays a literal: the attribute takes no expression.
    assert!(
        src.contains("#[diagnostic(code(\"h7/conflict\"), help(\"reload it and try again\"))]")
    );
    // Without codes, as for the sample crate, every code is its text.
    let plain = rust_registry::emit(&common::sample_ir());
    assert!(!plain.contains("h7_errors::"));
    assert!(plain.contains("                Self::Conflict => \"h7/conflict\",\n"));
}

#[test]
fn help_text_braces_are_escaped() {
    let f = h7_services_gen::load::parse_str("t.toml", "[service]\nname = \"T\"\nkey = \"t\"\nversion = \"1.0.0\"\ndoc = \"t\"\n[calls.c]\nerrors = [\"h7/e\"]\n[errors.e]\nmessage = \"x\"\nnext = \"run {this}\"\n").unwrap();
    let ir = h7_services_gen::ir::lower(&[f]).unwrap();
    assert!(rust_registry::emit(&ir).contains("help(\"run {{this}}\")"));
}

#[test]
fn a_service_error_is_a_diagnostic_and_keeps_it_through_with_cause() {
    assert!(rust_registry::RT.contains("impl miette::Diagnostic for ServiceError {"));
    assert!(rust_registry::RT.contains("Some(Box::new(&self.code))"));
    assert!(
        rust_registry::RT
            .contains("if self.next.is_empty() { None } else { Some(Box::new(&self.next)) }")
    );
    assert!(
        !rust_registry::RT.contains("#[error(\"{code}: {message}\")]"),
        "the code shows through miette, not in the message"
    );
    let src = rust_registry::emit(&common::sample_ir());
    assert!(src.contains(
        "        #[error(transparent)]\n        #[diagnostic(transparent)]\n        Other(rt::ServiceError),\n"
    ));
}

#[test]
fn dynamic_built_in_messages_start_with_the_registry_text() {
    let ir = common::sample_ir();
    let text = |code: &str| ir.code(code).unwrap().title.clone();
    let bad = text("h7/bad_request");
    let unknown = text("h7/unknown_method");
    assert!(rust_registry::RT.contains(&format!("format!(\"{bad}: {{why}}\")")));
    assert!(rust_registry::RT.contains(&format!(
        "format!(\"{unknown}: {{service}} has no method {{method}}\")"
    )));
    assert!(rust_registry::RT.contains(&format!(
        "format!(\"{unknown}: {{service}} has no remote {{remote}}\")"
    )));
    // And their next steps are the registry's.
    for code in ["h7/bad_request", "h7/unknown_method"] {
        let next = &ir.code(code).unwrap().next;
        assert!(
            rust_registry::RT.contains(&format!("\"{next}\")")),
            "{code}"
        );
    }
}

#[test]
fn schema_doc_lines_never_become_doctests() {
    let f = h7_services_gen::load::parse_str("t.toml", "[service]\nname = \"T\"\nkey = \"t\"\nversion = \"1.0.0\"\ndoc = \"t\"\n[calls.c]\nerrors = [\"h7/e\"]\n[errors.e]\ndoc = \"Prose.\\n```\\nlet x = 1;\\n```\\n    indented\\n~~~\"\nmessage = \"x\"\nnext = \"y\"\n").unwrap();
    let ir = h7_services_gen::ir::lower(&[f]).unwrap();
    let src = rust_registry::emit(&ir);
    assert!(src.contains("        /// Prose.\n        /// \\```\n        /// let x = 1;\n        /// \\```\n        /// indented\n        /// \\~~~\n"));
    assert!(!src.contains("///     indented"));
    format_rust(&src).unwrap();
}

#[test]
fn a_keyword_service_key_is_escaped_in_detail_paths() {
    let f = h7_services_gen::load::parse_str("t.toml", "[service]\nname = \"T\"\nkey = \"type\"\nversion = \"1.0.0\"\ndoc = \"t\"\n[calls.c]\nerrors = [\"h7/e\"]\n[errors.e]\nmessage = \"no {id}\"\nnext = \"y\"\nfields = { id = { n = 1, type = \"string\" } }\n").unwrap();
    let ir = h7_services_gen::ir::lower(&[f]).unwrap();
    let src = rust_registry::emit(&ir);
    assert!(src.contains("prost::Message::encode_to_vec(&pb::r#type::"));
    assert!(!src.contains("&pb::type::"));
    format_rust(&src).unwrap();
}

/// Server-only logged events are log kinds too (the gateway keeps them from
/// clients); a `summary` in the schema is the kind's summary.
#[test]
fn kinds_hold_every_logged_event_and_its_summary() {
    let body = "[events.seen]\ndoc = \"Seen.\"\nvisibility = \"server-only\"\nlog = true\nsummary = \"Saw {id}\"\nfields = { id = { n = 1, type = \"string\" } }\n[events.quiet]\ndoc = \"Not logged.\"\nvisibility = \"replicated\"\nfields = {}\n";
    let ir = common::valid_ir(&[(
        "tee.toml",
        format!("{}{body}", common::service_head("Tee", "tee")),
    )]);
    let src = rust_registry::emit(&ir);
    format_rust(&src).unwrap();
    assert!(src.contains("        KindInfo { kind: \"tee.seen\", service: \"tee\", event: \"seen\", message: \"h7.svc.tee.SeenEvent\", summary: \"Saw {id}\", visibility: Visibility::ServerOnly },\n"));
    assert!(!src.contains("kind: \"tee.quiet\""));
}
