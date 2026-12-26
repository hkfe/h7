#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use h7_services_gen::fmt::format_rust;
use h7_services_gen::ir::{self, Origin};
use h7_services_gen::load;
use h7_services_gen::model::{Coalesce, Direction, Isolation, WorkspaceAccess};
use h7_services_gen::types::*;

fn named(service: Option<&str>, name: &str) -> TypeRef {
    TypeRef::Named {
        service: service.map(str::to_string),
        name: name.to_string(),
    }
}

#[test]
fn parses_field_types() {
    assert_eq!(
        parse_type("string").unwrap(),
        FieldType {
            ty: TypeRef::Scalar(Scalar::String),
            optional: false
        }
    );
    assert!(parse_type("u64?").unwrap().optional);
    assert_eq!(
        parse_type("list<Item>").unwrap().ty,
        TypeRef::List(Box::new(named(None, "Item")))
    );
    assert_eq!(
        parse_type("map<string, other.Blob>").unwrap().ty,
        TypeRef::Map(Box::new(named(Some("other"), "Blob")))
    );
    assert!(matches!(
        parse_type("list<string>?"),
        Err(TypeError::OptionalCollection(_))
    ));
    assert!(matches!(
        parse_type("list<list<string>>"),
        Err(TypeError::Nested(_))
    ));
    assert!(matches!(
        parse_type("list<string?>"),
        Err(TypeError::Nested(_))
    ));
    assert!(matches!(
        parse_type("map<u32, string>"),
        Err(TypeError::MapKey(_))
    ));
    assert!(matches!(parse_type("item"), Err(TypeError::Unknown(_))));
    assert!(matches!(parse_type("a.b.C"), Err(TypeError::Unknown(_))));
    assert!(matches!(parse_type(" "), Err(TypeError::Empty)));
}

#[test]
fn field_types_have_one_spelling() {
    assert!(parse_type("map<string,string>").is_ok());
    for bad in [
        "Item ?",
        " Item",
        "Item ",
        "list< Item >",
        "list<Item >",
        "map< string, Item>",
        "map<string,  Item>",
        "map<string , Item>",
    ] {
        assert!(
            matches!(
                parse_type(bad),
                Err(TypeError::Unknown(_) | TypeError::MapKey(_))
            ),
            "{bad:?} should be refused"
        );
    }
}

#[test]
fn shows_field_types() {
    let t = parse_type("map<string, other.Blob>").unwrap();
    assert_eq!(t.display_in("sample"), "map<string, other.Blob>");
    let mut t = parse_type("Item?").unwrap();
    if let TypeRef::Named { service, .. } = &mut t.ty {
        *service = Some("sample".into());
    }
    assert_eq!(t.display_in("sample"), "Item?");
    assert_eq!(t.display_in("other"), "sample.Item?");
}

#[test]
fn parses_rates() {
    assert_eq!(
        parse_rate("20/s").unwrap(),
        Rate {
            count: 20,
            per: Per::Second
        }
    );
    assert_eq!(parse_rate("100/m").unwrap().to_string(), "100/m");
    assert!(parse_rate("0/s").is_err());
    assert!(parse_rate("5/h").is_err());
    assert!(parse_rate("x").is_err());
    for bad in ["+5/s", "-5/s", " 5/s", "5 /s", "5/ s", "5/s ", "/s", "5/"] {
        assert!(parse_rate(bad).is_err(), "{bad:?} should be refused");
    }
}

#[test]
fn lowers_the_sample() {
    let ir = common::sample_ir();
    let keys: Vec<_> = ir.services.iter().map(|s| s.key.as_str()).collect();
    assert_eq!(keys, ["other", "sample"]);
    let s = ir.service("sample").unwrap();
    let names: Vec<_> = s.messages.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "Item",
            "GetRequest",
            "GetReply",
            "RenameRequest",
            "RenameReply",
            "SetKeyRequest",
            "SetKeyReply",
            "WatchRequest",
            "WatchReply",
            "KeyRotatedEvent",
            "RenamedEvent",
            "FlashRemote",
            "MeasureRemote",
            "MeasureRemoteReply",
            "PingRemote",
            "TypingRemote",
            "BoardNode",
            "BoardView",
            "CardNode",
            "CardView",
            "VaultNode",
            "SampleMissingDetails",
        ]
    );
    let item = s.message("Item").unwrap();
    assert_eq!(item.origin, Origin::Type);
    assert_eq!(item.full, "h7.svc.sample.Item");
    assert_eq!(item.fields.first().unwrap().name, "id");
    assert_eq!(
        item.fields.last().unwrap().ty.ty,
        TypeRef::List(Box::new(named(Some("sample"), "Item")))
    );
    let blob = item.fields.iter().find(|f| f.name == "blob").unwrap();
    assert_eq!(blob.ty.ty, named(Some("other"), "Blob"));
    let view: Vec<_> = s
        .message("BoardView")
        .unwrap()
        .fields
        .iter()
        .map(|f| f.name.as_str())
        .collect();
    assert_eq!(view, ["title", "phase", "tokens"]);
    assert!(s.message("VaultView").is_none());
    assert_eq!(
        s.message("GetRequest").unwrap().schema_path(),
        "calls.get.args"
    );
    assert_eq!(
        s.message("BoardView").unwrap().schema_path(),
        "nodes.Board.props"
    );
    let get = s.calls.iter().find(|c| c.name == "get").unwrap();
    assert_eq!(get.requires.tool, "sample:get");
    assert_eq!(get.requires.isolation, Isolation::I4);
    let rename = s.calls.iter().find(|c| c.name == "rename").unwrap();
    assert_eq!(
        (rename.requires.tool.as_str(), rename.requires.workspace),
        ("sample:write", WorkspaceAccess::Write)
    );
    let set_key = s.calls.iter().find(|c| c.name == "set_key").unwrap();
    assert!(set_key.vault && !rename.vault);
    assert_eq!(set_key.requires.isolation, Isolation::I1);
    let watch = s.calls.iter().find(|c| c.name == "watch").unwrap();
    assert!(watch.requires.tokens && watch.requires.wall_clock && watch.requires.spawns);
    let measure = s.remotes.iter().find(|r| r.name == "measure").unwrap();
    assert_eq!(measure.direction, Direction::ClientToServer);
    assert_eq!(measure.reply.as_deref(), Some("MeasureRemoteReply"));
    let typing = s.remotes.iter().find(|r| r.name == "typing").unwrap();
    assert_eq!(typing.coalesce, Some(Coalesce::Latest));
    let codes: Vec<_> = ir.errors.iter().map(|e| e.code.as_str()).collect();
    assert_eq!(codes, ["h7/conflict", "h7/sample_missing"]);
    assert_eq!(ir.error("h7/conflict").unwrap().service, None);
    assert_eq!(
        ir.error("h7/sample_missing").unwrap().details.as_deref(),
        Some("SampleMissingDetails")
    );
    let errs: Vec<_> = s.errors(&ir).iter().map(|e| e.code.as_str()).collect();
    assert_eq!(errs, ["h7/conflict", "h7/sample_missing"]);
}

#[test]
fn finds_secrets_through_types() {
    let ir = common::sample_ir();
    assert!(ir.message_has_secret("sample", "SetKeyRequest"));
    assert!(!ir.message_has_secret("sample", "VaultNode"));
    assert!(!ir.message_has_secret("sample", "KeyRotatedEvent"));
    assert!(!ir.message_has_secret("sample", "Item"));
    assert!(!ir.message_has_secret("sample", "CardView"));

    let t = load::parse_str(
        "t.toml",
        &format!(
            "{HEAD}[types.K.fields]\nkey = {{ n = 1, type = \"string\", secret = true }}\n\
             [types.Plain.fields]\nx = {{ n = 1, type = \"string\" }}\n\
             [types.Cyc.fields]\nnext = {{ n = 1, type = \"list<Cyc>\" }}\n\
             [calls.store]\nargs = {{ keys = {{ n = 1, type = \"list<K>\" }} }}\nvault = true\n\
             [calls.by_name]\nargs = {{ keys = {{ n = 1, type = \"map<string, K>\" }} }}\nvault = true\n\
             [calls.remote_key]\nargs = {{ h = {{ n = 1, type = \"u.H?\" }} }}\nvault = true\n\
             [calls.plain]\nargs = {{ p = {{ n = 1, type = \"list<Plain>\" }}, c = {{ n = 2, type = \"Cyc\" }} }}\n"
        ),
    )
    .unwrap();
    let u = load::parse_str(
        "u.toml",
        "[service]\nname = \"U\"\nkey = \"u\"\nversion = \"1.0.0\"\ndoc = \"u\"\n\
         [types.H.fields]\nk = { n = 1, type = \"t.K\" }\n",
    )
    .unwrap();
    let ir = ir::lower(&[t, u]).unwrap_or_else(|d| panic!("{d:?}"));
    assert!(ir.message_has_secret("t", "K"));
    assert!(ir.message_has_secret("t", "StoreRequest"));
    assert!(ir.message_has_secret("t", "ByNameRequest"));
    assert!(ir.message_has_secret("t", "RemoteKeyRequest"));
    assert!(ir.message_has_secret("u", "H"));
    assert!(!ir.message_has_secret("t", "PlainRequest"));
    assert!(!ir.message_has_secret("t", "Cyc"));
    assert!(ir.type_has_secret(&TypeRef::List(Box::new(named(Some("t"), "K")))));
    assert!(ir.type_has_secret(&TypeRef::Map(Box::new(named(Some("u"), "H")))));
    assert!(!ir.type_has_secret(&TypeRef::List(Box::new(named(Some("t"), "Cyc")))));
    assert!(!ir.type_has_secret(&TypeRef::Scalar(Scalar::String)));
}

#[test]
fn lowering_sorts_services_by_file_name() {
    let svc = |file: &str, key: &str| {
        load::parse_str(
            file,
            &format!(
                "[service]\nname = \"S\"\nkey = \"{key}\"\nversion = \"1.0.0\"\ndoc = \"s\"\n"
            ),
        )
        .unwrap()
    };
    let ir = ir::lower(&[svc("b.toml", "b"), svc("a.toml", "a"), svc("c.toml", "c")]).unwrap();
    let files: Vec<_> = ir.services.iter().map(|s| s.file.as_str()).collect();
    assert_eq!(files, ["a.toml", "b.toml", "c.toml"]);
}

#[test]
fn load_dir_skips_folders_named_like_schemas() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("x.toml")).unwrap();
    std::fs::write(
        dir.path().join("a.toml"),
        "[service]\nname = \"A\"\nkey = \"a\"\nversion = \"1.0.0\"\ndoc = \"a\"\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("notes.txt"), "not a schema").unwrap();
    let files = load::load_dir(dir.path()).unwrap();
    let names: Vec<_> = files.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["a.toml"]);
}

const HEAD: &str = "[service]\nname = \"T\"\nkey = \"t\"\nversion = \"1.0.0\"\ndoc = \"t\"\n";

#[test]
fn lowering_reports_bad_types_at_their_key() {
    let f = load::parse_str(
        "t.toml",
        &format!("{HEAD}[types.A.fields]\nx = {{ n = 1, type = \"list<string>?\" }}\n"),
    )
    .unwrap();
    let d = ir::lower(&[f]).unwrap_err();
    assert_eq!(
        d[0].to_string(),
        "t.toml: types.A.fields.x: `list<string>?`: a list or map cannot be optional; leave out `?`"
    );
}

#[test]
fn shared_files_hold_only_errors() {
    let f = load::parse_str("s.toml", "[types.A]\nfields = {}\n").unwrap();
    let d = ir::lower(&[f]).unwrap_err();
    assert_eq!(d[0].path, "types");
}

#[test]
fn unknown_keys_are_refused() {
    assert!(load::parse_str("t.toml", &format!("{HEAD}bogus = 1\n")).is_err());
    assert!(
        load::parse_str(
            "t.toml",
            "[service]\nname = \"T\"\nkey = \"t\"\nversion = \"1.0.0\"\n"
        )
        .is_err()
    );
}

/// Prose ends up in `//` and `--` comments and Markdown table rows, where a
/// lone CR, U+2028 or U+2029 would end the line early: lowering makes every
/// line break `\n`.
#[test]
fn prose_line_breaks_become_newlines() {
    for sep in ["\\r", "\\r\\n", "\\u2028", "\\u2029"] {
        let doc = format!("doc = \"a{sep}b\"");
        let text = format!(
            "[service]\nname = \"T\"\nkey = \"t\"\nversion = \"1.0.0\"\n{doc}\n\
             [types.A]\n{doc}\n[types.A.fields]\nx = {{ n = 1, type = \"string\", {doc} }}\n\
             [enums.E]\n{doc}\nvalues = {{ a = 1 }}\n\
             [calls.c]\n{doc}\n\
             [events.e]\n{doc}\nvisibility = \"replicated\"\n\
             [remotes.r]\n{doc}\nkind = \"event\"\ndirection = \"both\"\nrate = \"1/s\"\n\
             [nodes.N]\n{doc}\npath = \"t/x\"\nvisibility = \"replicated\"\n\
             [nodes.N.props]\np = {{ n = 1, type = \"string\", visibility = \"replicated\", {doc} }}\n\
             [actions.go]\n{doc}\nlabel = \"a{sep}b\"\n\
             [errors.gone]\n{doc}\nmessage = \"a{sep}b\"\nnext = \"a{sep}b\"\n"
        );
        let shared_text =
            format!("[errors.shared]\n{doc}\nmessage = \"a{sep}b\"\nnext = \"a{sep}b\"\n");
        let ir = ir::lower(&[
            load::parse_str("t.toml", &text).unwrap(),
            load::parse_str("shared.toml", &shared_text).unwrap(),
        ])
        .unwrap();
        let s = ir.service("t").unwrap();
        let a = s.message("A").unwrap();
        let gone = ir.error("h7/gone").unwrap();
        let shared = ir.error("h7/shared").unwrap();
        let prop = &s.message("NNode").unwrap().fields[0];
        let prose = [
            ("service", &s.doc),
            ("type", &a.doc),
            ("field", &a.fields[0].doc),
            ("enum", &s.enum_("E").unwrap().doc),
            ("call", &s.calls[0].doc),
            ("event", &s.events[0].doc),
            ("remote", &s.remotes[0].doc),
            ("node", &s.nodes[0].doc),
            ("error doc", &gone.doc),
            ("error message", &gone.message),
            ("error next", &gone.next),
            ("node prop", &prop.doc),
            ("action doc", &s.actions[0].doc),
            ("action label", &s.actions[0].label),
            ("shared error doc", &shared.doc),
            ("shared error message", &shared.message),
            ("shared error next", &shared.next),
        ];
        for (what, text) in prose {
            assert_eq!(text, "a\nb", "{what} doc written with {sep}");
        }
    }
}

#[test]
fn formats_rust() {
    assert_eq!(format_rust("pub fn a(){}").unwrap(), "pub fn a() {}\n");
    assert!(format_rust("fn (").is_err());
}
