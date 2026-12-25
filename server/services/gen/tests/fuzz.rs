//! Randomized tests for every parser and checker in the generator: the
//! field-type and rate grammars, error-message placeholders, the schema and
//! lock TOML, the CLI arguments, and the whole pipeline (lower, validate,
//! lock, emit) on generated schemas full of awkward names and prose.
//!
//! `PROPTEST_CASES` sets the number of cases (each test's own count by
//! default; the deep devbox runs use 200000).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};

use h7_services_gen::emit::rust::RustOptions;
use h7_services_gen::generate;
use h7_services_gen::ir::{self, Ir};
use h7_services_gen::load;
use h7_services_gen::lock::{self, Lock};
use h7_services_gen::model::{
    CallDef, Coalesce, Direction, EnumDef, ErrorDef, EventDef, Field, Isolation, NodeDef, Prop,
    RemoteDef, RemoteKind, Requires, SchemaFile, ServiceHeader, TypeDef, Visibility,
    WorkspaceAccess,
};
use h7_services_gen::types::{FieldType, Scalar, TypeRef, parse_rate, parse_type};
use h7_services_gen::validate::{self, placeholders};
use proptest::prelude::*;

const SAMPLE: &str = include_str!("fixtures/sample/sample.toml");
const OTHER: &str = include_str!("fixtures/sample/other.toml");
const SHARED: &str = include_str!("fixtures/sample/shared.toml");
const SAMPLE_LOCK: &str = include_str!("fixtures/sample/fields.lock");

// ---------------------------------------------------------------- grammars

fn scalar() -> impl Strategy<Value = Scalar> {
    proptest::sample::select(Scalar::ALL.to_vec())
}

fn ident(upper: bool) -> impl Strategy<Value = String> {
    if upper {
        "[A-Z][A-Za-z0-9_]{0,6}".boxed()
    } else {
        "[a-z][a-z0-9_]{0,6}".boxed()
    }
}

fn element() -> impl Strategy<Value = TypeRef> {
    prop_oneof![
        scalar().prop_map(TypeRef::Scalar),
        (proptest::option::of(ident(false)), ident(true))
            .prop_map(|(service, name)| TypeRef::Named { service, name }),
    ]
}

fn field_type() -> impl Strategy<Value = FieldType> {
    prop_oneof![
        (element(), any::<bool>()).prop_map(|(ty, optional)| FieldType { ty, optional }),
        element().prop_map(|e| FieldType {
            ty: TypeRef::List(Box::new(e)),
            optional: false
        }),
        element().prop_map(|e| FieldType {
            ty: TypeRef::Map(Box::new(e)),
            optional: false
        }),
    ]
}

/// Text near the type grammar: pieces of valid types glued together.
fn type_ish() -> impl Strategy<Value = String> {
    let piece = proptest::sample::select(vec![
        "list<",
        "map<",
        "string",
        ",",
        ", ",
        ">",
        "?",
        ".",
        "Item",
        "x",
        "u64",
        " ",
        "<",
        "",
        "map<string, ",
        "list<list<",
        "\u{0}",
        "é",
        "_",
        "1",
    ]);
    prop_oneof![
        proptest::collection::vec(piece, 0..8).prop_map(|v| v.concat()),
        any::<String>(),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2048))]

    /// Any text: no panic, and an accepted type prints back to itself.
    #[test]
    fn parse_type_never_panics_and_round_trips(src in type_ish()) {
        if let Ok(t) = parse_type(&src) {
            // `display_in` writes `map<string, T>` with the one space; the
            // parser also takes it without, so compare parsed forms.
            let shown = t.display_in("\u{0}none");
            prop_assert_eq!(parse_type(&shown), Ok(t.clone()), "{:?} -> {:?}", src, shown);
            if !src.contains(",") {
                prop_assert_eq!(shown, src);
            }
        }
    }

    /// Every type the grammar can describe parses back from its text.
    #[test]
    fn every_grammar_type_round_trips(t in field_type()) {
        let shown = t.display_in("\u{0}none");
        prop_assert_eq!(parse_type(&shown), Ok(t), "{}", shown);
    }

    /// A type written in service `own` prints its own names bare, and
    /// parses back to the same type once `own` is filled in again.
    #[test]
    fn own_names_print_bare(t in field_type(), own in ident(false)) {
        let qualify = |r: &TypeRef| -> TypeRef {
            fn q(r: &TypeRef, own: &str) -> TypeRef {
                match r {
                    TypeRef::Named { service: None, name } => TypeRef::Named { service: Some(own.to_string()), name: name.clone() },
                    TypeRef::List(i) => TypeRef::List(Box::new(q(i, own))),
                    TypeRef::Map(i) => TypeRef::Map(Box::new(q(i, own))),
                    other => other.clone(),
                }
            }
            q(r, &own)
        };
        let full = FieldType { ty: qualify(&t.ty), optional: t.optional };
        let back = parse_type(&full.display_in(&own)).unwrap();
        prop_assert_eq!(FieldType { ty: qualify(&back.ty), optional: back.optional }, full);
    }

    /// Rates: no panic; an accepted rate prints as `N/s` or `N/m` and parses back.
    #[test]
    fn parse_rate_never_panics_and_round_trips(
        src in prop_oneof!["[0-9+ -]{0,12}/[smh ]{0,2}", any::<String>()],
    ) {
        if let Ok(r) = parse_rate(&src) {
            prop_assert!(r.count >= 1);
            prop_assert_eq!(parse_rate(&r.to_string()), Ok(r));
        }
    }

    /// Placeholders: no panic, and every name found is snake_case and in the message.
    #[test]
    fn placeholders_never_panic(msg in prop_oneof!["[a-z{}_ 0-9]{0,24}", any::<String>()]) {
        if let Ok(names) = placeholders(&msg) {
            for n in names {
                prop_assert!(validate::is_snake(&n));
                let wrapped = format!("{{{n}}}");
                prop_assert!(msg.contains(&wrapped));
            }
        }
    }

    /// CLI arguments: never a panic, whatever is passed.
    #[test]
    fn parse_args_never_panics(args in proptest::collection::vec(
        prop_oneof![
            proptest::sample::select(vec!["--schema", "--lock", "--out", "--write-lock", "--check", "--no-luau", "-h", "--"]).prop_map(String::from),
            any::<String>(),
        ],
        0..8,
    )) {
        let _ = generate::parse_args(args);
    }
}

// ---------------------------------------------------------- TOML mutation

/// Line-level and byte-level edits of a valid file.
fn mutate(text: &str, edits: &[(u8, usize, String)]) -> String {
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    for (op, at, s) in edits {
        if lines.is_empty() {
            lines.push(s.clone());
            continue;
        }
        let i = at % lines.len();
        match op % 6 {
            0 => {
                lines.remove(i);
            }
            1 => {
                let l = lines[i].clone();
                lines.insert(i, l);
            }
            2 => lines.insert(i, s.clone()),
            3 => {
                let l = &mut lines[i];
                let cut = l
                    .char_indices()
                    .map(|(c, _)| c)
                    .nth(at % (l.chars().count() + 1))
                    .unwrap_or(l.len());
                l.insert_str(cut, s);
            }
            4 => {
                // Swap a number for another.
                lines[i] = lines[i].replacen(|c: char| c.is_ascii_digit(), s, 1);
            }
            _ => {
                let j = (at / 7) % lines.len();
                lines.swap(i, j);
            }
        }
    }
    lines.join("\n")
}

fn edits() -> impl Strategy<Value = Vec<(u8, usize, String)>> {
    let snippet = prop_oneof![
        proptest::sample::select(vec![
            "0",
            "19000",
            "536870912",
            "4294967295",
            "\"list<string>\"",
            "true",
            "{",
            "}",
            "[",
            "]",
            "\"\"",
            "type",
            "match",
            "\\r",
            "\\u2028",
            "*/",
            "```",
            "?",
            "x = { n = 1, type = \"string\" }",
            "[calls.type]",
            "[types.Option]",
            "[nodes.X]\npath = \"node/{a}\"\nvisibility = \"replicated\"",
        ])
        .prop_map(String::from),
        "[ -~]{0,8}",
    ];
    proptest::collection::vec((any::<u8>(), any::<usize>(), snippet), 0..6)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Any text as a schema file: no panic anywhere before emitting.
    #[test]
    fn schema_text_never_panics(text in any::<String>()) {
        if let Ok(f) = load::parse_str("t.toml", &text) {
            check_files(vec![f]);
        }
    }

    /// The sample schema, edited: whatever survives parsing runs the whole
    /// pipeline, and a schema that validates always generates.
    #[test]
    fn edited_sample_runs_the_pipeline(which in 0usize..3, e in edits()) {
        let mut texts = [("other.toml", OTHER.to_string()), ("sample.toml", SAMPLE.to_string()), ("shared.toml", SHARED.to_string())];
        texts[which].1 = mutate(&texts[which].1, &e);
        let mut files = Vec::new();
        for (name, text) in &texts {
            match load::parse_str(name, text) {
                Ok(f) => files.push(f),
                Err(_) => return Ok(()),
            }
        }
        check_files(files);
    }

    /// Any text as a lock file: no panic; an accepted lock writes back to itself.
    #[test]
    fn lock_text_never_panics(text in prop_oneof![any::<String>(), edits().prop_map(|e| mutate(SAMPLE_LOCK, &e))]) {
        if let Ok(l) = lock::parse("fields.lock", &text) {
            let back = lock::parse("fields.lock", &lock::render(&l).unwrap()).unwrap();
            prop_assert_eq!(back, l.clone());
            // A lock is checked before any schema is read: never a panic.
            let _ = lock::check(&Ir { services: vec![], errors: vec![] }, &l);
            let sample = sample_ir();
            if let Ok(next) = lock::check(&sample, &l) {
                lock_invariants(&l, &next);
            }
        }
    }
}

fn sample_ir() -> Ir {
    let files = vec![
        load::parse_str("other.toml", OTHER).unwrap(),
        load::parse_str("sample.toml", SAMPLE).unwrap(),
        load::parse_str("shared.toml", SHARED).unwrap(),
    ];
    ir::lower(&files).unwrap()
}

// ------------------------------------------------------ generated schemas

/// Keys: valid ones, keywords, generated-module names and bad case.
fn key() -> impl Strategy<Value = String> {
    prop_oneof![
        8 => proptest::sample::select(vec!["alpha", "beta", "gamma_x", "a1", "sample", "other", "item"]),
        1 => proptest::sample::select(vec!["type", "match", "gen", "pb", "rt", "common", "registry", "self", "Alpha", "a__b", "a_", "alpha_event", "r#x", "", "async", "core", "std", "prost", "h7_errors"]),
    ]
    .prop_map(String::from)
}

/// Type, enum and node names.
fn pascal() -> impl Strategy<Value = String> {
    prop_oneof![
        6 => proptest::sample::select(vec!["Item", "Blob", "Phase", "Thing", "ItemX", "Card", "Board"]),
        2 => proptest::sample::select(vec![
            "Option", "Result", "String", "Vec", "Box", "Some", "None", "Ok", "Err", "Self_", "Default",
            "Message", "Debug", "Clone", "Error", "Future", "Stream", "Signal", "Call", "Reply", "Event",
            "StreamClose", "ServiceError", "Request", "GetRequest", "Unspecified", "Alpha", "AlphaItem",
            "Type", "HashMap", "BTreeMap", "Bytes", "Any", "Duration", "Timestamp", "Value",
            "Descriptors", "Registry", "Service", "AlphaService", "AlphaError", "Other", "Global",
            "H7", "Luau", "Lua", "Transport", "Pb", "Rt", "Number", "Boolean", "Buffer", "Nil", "Table",
        ]),
        1 => proptest::sample::select(vec!["item", "Item_x", "ITEM", "I", "A1", "X2y", "Self", "Ab_c", "", "Ünï"]),
    ]
    .prop_map(String::from)
}

/// Field, call, event, remote, error and enum value names.
fn snake() -> impl Strategy<Value = String> {
    prop_oneof![
        6 => proptest::sample::select(vec!["id", "name", "item", "items", "count", "at", "note", "get", "list", "put_item", "watch", "renamed", "x", "y", "foo_1", "foo1", "value"]),
        3 => proptest::sample::select(vec![
            "type", "match", "gen", "async", "await", "dyn", "try", "ref", "fn", "mod", "use", "loop",
            "self", "super", "crate", "source", "backtrace", "default", "message", "end", "local",
            "function", "nil", "not", "and", "or", "repeat", "until", "then", "elseif", "export",
            "typeof", "continue", "constructor", "transport", "prototype", "new", "delete", "class",
            "enum", "interface", "case", "unspecified", "other", "event_x", "remote_x", "node_x",
            "encode", "decode", "clear", "merge", "encoded_len", "set_x", "x_", "on_x", "fire_x",
            "invoke_x", "listen_x", "fmt", "clone", "eq", "hash", "into", "from", "key", "string",
            "bytes", "map", "list", "optional", "repeated", "reserved", "syntax", "package", "option",
            "oneof", "service", "rpc", "returns", "stream", "to_string", "r#x", "__proto__", "error",
            "details", "code", "next", "cause", "method", "args", "body", "result", "ok", "target",
        ]),
        1 => proptest::sample::select(vec!["Id", "a__b", "1x", "x-y", "", "é", "x.y", "a b"]),
    ]
    .prop_map(String::from)
}

/// Prose: plain text, or text full of line breaks, comment closers,
/// fences, braces, quotes and control characters.
fn prose() -> impl Strategy<Value = String> {
    let bit = proptest::sample::select(vec![
        "a",
        " ",
        "word",
        "\n",
        "\r",
        "\r\n",
        "\u{2028}",
        "\u{2029}",
        "\u{85}",
        "*/",
        "/*",
        "-->",
        "--[[",
        "]]",
        "```",
        "~~~",
        "    code",
        "\t",
        "{",
        "}",
        "{{",
        "\"",
        "'",
        "`",
        "${x}",
        "\\",
        "\\n",
        "#",
        "|",
        "<",
        ">",
        "&",
        "\u{0}",
        "\u{7}",
        "\u{1b}[31m",
        "é",
        "\u{feff}",
        "//",
        "#[",
        "@param",
        "*",
        "\u{200b}",
        "<!--",
        "</script>",
    ]);
    prop_oneof![
        3 => "[a-z ]{0,12}".boxed(),
        2 => proptest::collection::vec(bit, 0..6).prop_map(|v| v.concat()).boxed(),
        1 => any::<String>().boxed(),
    ]
}

fn type_text(keys: Vec<String>) -> impl Strategy<Value = String> {
    let named = (
        proptest::option::of(proptest::sample::select(keys)),
        pascal(),
    )
        .prop_map(|(k, n)| match k {
            Some(k) => format!("{k}.{n}"),
            None => n,
        });
    let scalar = scalar().prop_map(|s| s.as_str().to_string());
    let elem = prop_oneof![3 => scalar, 2 => named];
    prop_oneof![
        12 => (elem.clone(), any::<bool>()).prop_map(|(e, o)| if o { format!("{e}?") } else { e }),
        3 => elem.clone().prop_map(|e| format!("list<{e}>")),
        3 => elem.prop_map(|e| format!("map<string, {e}>")),
        1 => type_ish(),
    ]
}

fn number(i: usize) -> impl Strategy<Value = u32> {
    let i = u32::try_from(i).unwrap_or(1) + 1;
    prop_oneof![
        20 => Just(i),
        1 => proptest::sample::select(vec![0, 1, 2, 18_999, 19_000, 19_999, 20_000, 536_870_911, 536_870_912, u32::MAX]),
    ]
}

fn fields(keys: Vec<String>, max: usize) -> impl Strategy<Value = BTreeMap<String, Field>> {
    proptest::collection::vec(
        (
            snake(),
            type_text(keys),
            prose(),
            proptest::bool::weighted(0.05),
        ),
        0..max,
    )
    .prop_flat_map(|v| {
        let numbered: Vec<_> = v
            .into_iter()
            .enumerate()
            .map(|(i, (name, ty, doc, secret))| {
                (Just(name), Just(ty), Just(doc), Just(secret), number(i))
            })
            .collect();
        numbered
    })
    .prop_map(|v| {
        v.into_iter()
            .map(|(name, ty, doc, secret, n)| (name, Field { n, ty, doc, secret }))
            .collect()
    })
}

fn props(keys: Vec<String>) -> impl Strategy<Value = BTreeMap<String, Prop>> {
    proptest::collection::vec(
        (
            snake(),
            type_text(keys),
            prose(),
            visibility(),
            any::<bool>(),
        ),
        0..4,
    )
    .prop_map(|v| {
        v.into_iter()
            .enumerate()
            .map(|(i, (name, ty, doc, visibility, coalesce))| {
                let n = u32::try_from(i).unwrap() + 1;
                (
                    name,
                    Prop {
                        n,
                        ty,
                        doc,
                        visibility,
                        coalesce,
                    },
                )
            })
            .collect()
    })
}

fn visibility() -> impl Strategy<Value = Visibility> {
    prop_oneof![Just(Visibility::Replicated), Just(Visibility::ServerOnly)]
}

fn requires() -> impl Strategy<Value = Requires> {
    (
        proptest::option::of(prop_oneof![
            4 => proptest::sample::select(vec!["alpha:write", "beta:x.y", "alpha:get", "a:b"]).prop_map(String::from),
            1 => "[a-z:._A-Z]{0,8}",
        ]),
        proptest::sample::select(vec![WorkspaceAccess::None, WorkspaceAccess::Read, WorkspaceAccess::Write]),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        proptest::sample::select(vec![Isolation::I0, Isolation::I1, Isolation::I2, Isolation::I3, Isolation::I4]),
    )
        .prop_map(|(tool, workspace, tokens, wall_clock, spawns, isolation)| Requires {
            tool,
            workspace,
            tokens,
            wall_clock,
            spawns,
            isolation,
        })
}

fn codes() -> impl Strategy<Value = Vec<String>> {
    proptest::collection::vec(
        prop_oneof![
            4 => proptest::sample::select(vec!["h7/missing", "h7/conflict", "h7/busy", "h7/denied", "h7/id", "h7/type"]).prop_map(String::from),
            1 => "[a-z/_7]{0,10}",
        ],
        0..3,
    )
}

fn calls(keys: Vec<String>) -> impl Strategy<Value = BTreeMap<String, CallDef>> {
    proptest::collection::btree_map(
        snake(),
        (
            prose(),
            fields(keys.clone(), 4),
            fields(keys, 3),
            requires(),
            codes(),
            proptest::bool::weighted(0.2),
            proptest::bool::weighted(0.15),
        )
            .prop_map(
                |(doc, args, returns, requires, errors, stream, vault)| CallDef {
                    doc,
                    args,
                    returns,
                    requires,
                    errors,
                    stream,
                    vault,
                },
            ),
        0..4,
    )
}

fn events(keys: Vec<String>) -> impl Strategy<Value = BTreeMap<String, EventDef>> {
    proptest::collection::btree_map(
        snake(),
        (prose(), fields(keys, 3), visibility(), any::<bool>()).prop_map(
            |(doc, fields, visibility, log)| EventDef {
                doc,
                fields,
                visibility,
                log,
            },
        ),
        0..3,
    )
}

fn error_message() -> impl Strategy<Value = String> {
    prop_oneof![
        3 => proptest::sample::select(vec!["no item {id}", "it failed", "{name} is {count}", "bad {x}", "{type} broke", "{{x}}", "{", "}", "{Id}", ""]).prop_map(String::from),
        2 => prose(),
    ]
}

fn errors(keys: Vec<String>, shared: bool) -> impl Strategy<Value = BTreeMap<String, ErrorDef>> {
    let flds = if shared {
        fields(keys, 1).prop_map(|_| BTreeMap::new()).boxed()
    } else {
        fields(keys, 3).boxed()
    };
    proptest::collection::btree_map(
        snake(),
        (
            proptest::option::of(prop_oneof![
                3 => proptest::sample::select(vec!["h7/missing", "h7/conflict", "h7/busy", "h7/id"]).prop_map(String::from),
                1 => "[a-zA-Z/_7]{0,10}",
            ]),
            error_message(),
            prose(),
            prose(),
            flds,
        )
            .prop_map(|(code, message, next, doc, fields)| ErrorDef { code, message, next, doc, fields }),
        0..3,
    )
}

fn remotes(keys: Vec<String>) -> impl Strategy<Value = BTreeMap<String, RemoteDef>> {
    let kind = proptest::sample::select(vec![
        RemoteKind::Event,
        RemoteKind::Function,
        RemoteKind::Unreliable,
    ]);
    let dir = proptest::option::of(proptest::sample::select(vec![
        Direction::ClientToServer,
        Direction::ServerToClient,
        Direction::Both,
    ]));
    let coalesce = proptest::option::of(proptest::sample::select(vec![
        Coalesce::Latest,
        Coalesce::Drop,
    ]));
    let rate = prop_oneof![
        4 => proptest::sample::select(vec!["5/s", "100/m", "1/s", "4294967295/m"]).prop_map(String::from),
        1 => "[0-9/smh+ -]{0,6}",
    ];
    proptest::collection::btree_map(
        snake(),
        (
            prose(),
            kind,
            dir,
            fields(keys.clone(), 3),
            fields(keys, 2),
            requires(),
            rate,
            coalesce,
        )
            .prop_map(
                |(doc, kind, direction, args, returns, requires, rate, coalesce)| {
                    // Mostly shapes that validate: functions have no direction
                    // and only unreliable remotes coalesce.
                    RemoteDef {
                        doc,
                        kind,
                        direction,
                        args,
                        returns,
                        requires,
                        rate,
                        coalesce,
                    }
                },
            ),
        0..3,
    )
}

fn node_path() -> impl Strategy<Value = String> {
    prop_oneof![
        5 => proptest::sample::select(vec![
            "thing/{id}", "thing/{board}/card/{id}", "item/1", "a/b", "x/{id}/y/{n}", "thing/{id}/x/{id}",
            "node/{id}", "a/b/c", "", "/", "a//b", "a/{}", "a/{A}", "a/{id", "Thing/x", "a/b/", "{a}/b",
        ]).prop_map(String::from),
        1 => "[a-z{}/1_]{0,12}",
    ]
}

fn nodes(keys: Vec<String>) -> impl Strategy<Value = BTreeMap<String, NodeDef>> {
    proptest::collection::btree_map(
        pascal(),
        (
            prose(),
            node_path(),
            visibility(),
            proptest::collection::vec(pascal(), 0..2),
            props(keys),
        )
            .prop_map(|(doc, path, visibility, children, props)| NodeDef {
                doc,
                path,
                visibility,
                children,
                props,
            }),
        0..3,
    )
}

fn enums() -> impl Strategy<Value = BTreeMap<String, EnumDef>> {
    proptest::collection::btree_map(
        pascal(),
        (
            prose(),
            proptest::collection::vec(snake(), 1..4).prop_flat_map(|names| {
                let v: Vec<_> = names
                    .into_iter()
                    .enumerate()
                    .map(|(i, n)| (Just(n), number(i)))
                    .collect();
                v
            }),
        )
            .prop_map(|(doc, values)| EnumDef {
                doc,
                values: values.into_iter().collect(),
            }),
        0..3,
    )
}

fn types(keys: Vec<String>) -> impl Strategy<Value = BTreeMap<String, TypeDef>> {
    proptest::collection::btree_map(
        pascal(),
        (prose(), fields(keys, 5)).prop_map(|(doc, fields)| TypeDef { doc, fields }),
        0..4,
    )
}

fn version() -> impl Strategy<Value = String> {
    prop_oneof![
        8 => proptest::sample::select(vec!["1.0.0", "0.1.0", "2.3.4-beta.1", "1.0.0+build.5"]).prop_map(String::from),
        1 => "[0-9.a-z+-]{0,8}",
    ]
}

fn service_file(key: String, keys: Vec<String>) -> impl Strategy<Value = SchemaFile> {
    use heck::ToUpperCamelCase;
    let name = prop_oneof![8 => Just(key.to_upper_camel_case()), 1 => pascal()];
    (
        (name, version(), prose()),
        types(keys.clone()),
        enums(),
        calls(keys.clone()),
        events(keys.clone()),
        errors(keys.clone(), false),
        remotes(keys.clone()),
        nodes(keys),
    )
        .prop_map(
            move |((name, version, doc), types, enums, calls, events, errors, remotes, nodes)| {
                SchemaFile {
                    service: Some(ServiceHeader {
                        name,
                        key: key.clone(),
                        version,
                        doc,
                    }),
                    types,
                    enums,
                    calls,
                    events,
                    errors,
                    remotes,
                    nodes,
                }
            },
        )
}

fn shared_file(keys: Vec<String>) -> impl Strategy<Value = SchemaFile> {
    errors(keys, true).prop_map(|errors| SchemaFile {
        service: None,
        types: BTreeMap::new(),
        enums: BTreeMap::new(),
        calls: BTreeMap::new(),
        events: BTreeMap::new(),
        errors,
        remotes: BTreeMap::new(),
        nodes: BTreeMap::new(),
    })
}

/// One to three service files (keys mostly distinct) and maybe a shared one.
fn schema() -> impl Strategy<Value = Vec<(String, SchemaFile)>> {
    (proptest::collection::vec(key(), 1..4), any::<bool>()).prop_flat_map(|(keys, shared)| {
        let files: Vec<_> = keys
            .iter()
            .enumerate()
            .map(|(i, k)| {
                service_file(k.clone(), keys.clone()).prop_map(move |f| (format!("s{i}.toml"), f))
            })
            .collect();
        let shared_f = if shared {
            shared_file(keys.clone())
                .prop_map(|f| Some(("zz_shared.toml".to_string(), f)))
                .boxed()
        } else {
            Just(None).boxed()
        };
        (files, shared_f).prop_map(|(mut files, s)| {
            files.extend(s);
            files
        })
    })
}

/// A node path validation takes: kind/id pairs, distinct `{name}` ids, no `node` kind.
fn path_ok(path: &str) -> bool {
    use validate::is_snake;
    let segs: Vec<&str> = path.split('/').collect();
    let mut names = BTreeSet::new();
    segs.len() >= 2
        && segs.len().is_multiple_of(2)
        && segs.chunks(2).all(|p| {
            let (kind, id) = (p[0], p[1]);
            let named = id.strip_prefix('{').and_then(|x| x.strip_suffix('}'));
            is_snake(kind)
                && kind != "node"
                && match named {
                    Some(n) => is_snake(n) && names.insert(n),
                    None => {
                        is_snake(id) || (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
                    }
                }
        })
}

fn fix_tool(r: &mut Requires) {
    use validate::is_snake;
    let ok = r.tool.as_deref().is_none_or(|t| {
        t.split_once(':')
            .is_some_and(|(a, n)| is_snake(a) && n.split('.').all(is_snake))
    });
    if !ok {
        r.tool = None;
    }
}

/// Pushes a generated schema toward validity, so most cases reach the
/// emitters: it drops what the format plainly refuses and keeps every
/// awkward name the format allows (keywords, prelude names, near-collisions)
/// and all the prose.
fn repair(mut files: Vec<(String, SchemaFile)>) -> Vec<(String, SchemaFile)> {
    use validate::{is_pascal, is_snake};
    let mut keys = BTreeSet::new();
    files.retain(|(_, f)| {
        f.service
            .as_ref()
            .is_none_or(|h| is_snake(&h.key) && keys.insert(h.key.clone()))
    });
    let fix_fields = |fl: &mut BTreeMap<String, Field>, allow_secret: bool| {
        fl.retain(|name, _| is_snake(name) && !["self", "super", "crate"].contains(&name.as_str()));
        let mut seen = BTreeSet::new();
        fl.retain(|_, f| {
            (1..=536_870_911).contains(&f.n)
                && !(19_000..=19_999).contains(&f.n)
                && seen.insert(f.n)
        });
        for f in fl.values_mut() {
            f.secret &= allow_secret;
            if parse_type(&f.ty).is_err() {
                f.ty = "string".to_string();
            }
        }
    };
    // Every (key, name) a field may name: types and enums, after renames.
    let mut known: BTreeSet<(String, String)> = BTreeSet::new();
    for (_, f) in &mut files {
        let Some(h) = &mut f.service else {
            f.errors.retain(|n, _| is_snake(n));
            continue;
        };
        if !is_pascal(&h.name) {
            use heck::ToUpperCamelCase;
            h.name = h.key.to_upper_camel_case();
        }
        if semver::Version::parse(&h.version).is_err() {
            h.version = "1.0.0".to_string();
        }
        let key = h.key.clone();
        let svc = h.name.clone();
        f.types.retain(|n, _| is_pascal(n) && *n != svc);
        f.enums.retain(|n, _| *n != svc);
        f.enums
            .retain(|n, _| is_pascal(n) && !f.types.contains_key(n));
        f.nodes.retain(|n, _| is_pascal(n));
        f.calls.retain(|n, _| is_snake(n));
        f.events.retain(|n, _| is_snake(n));
        f.remotes.retain(|n, _| is_snake(n));
        f.errors.retain(|n, _| is_snake(n));
        for e in f.enums.values_mut() {
            let mut seen = BTreeSet::new();
            e.values
                .retain(|n, v| is_snake(n) && n != "unspecified" && *v != 0 && seen.insert(*v));
            if e.values.is_empty() {
                e.values.insert("one".to_string(), 1);
            }
        }
        for n in f.types.keys().chain(f.enums.keys()) {
            known.insert((key.clone(), n.clone()));
        }
    }
    let fix_type = |ty: &mut String, key: &str| {
        let Ok(t) = parse_type(ty) else {
            *ty = "string".to_string();
            return;
        };
        fn named(t: &TypeRef) -> Option<(Option<&String>, &String)> {
            match t {
                TypeRef::Named { service, name } => Some((service.as_ref(), name)),
                TypeRef::List(i) | TypeRef::Map(i) => named(i),
                TypeRef::Scalar(_) => None,
            }
        }
        if let Some((svc, name)) = named(&t.ty) {
            let k = svc.cloned().unwrap_or_else(|| key.to_string());
            if !known.contains(&(k, name.clone())) {
                *ty = "u64".to_string();
            }
        }
    };
    let mut declared: BTreeSet<String> = BTreeSet::new();
    for (_, f) in &mut files {
        let key = f
            .service
            .as_ref()
            .map(|h| h.key.clone())
            .unwrap_or_default();
        for t in f.types.values_mut() {
            fix_fields(&mut t.fields, false);
            for fl in t.fields.values_mut() {
                fix_type(&mut fl.ty, &key);
            }
        }
        for c in f.calls.values_mut() {
            fix_tool(&mut c.requires);
            fix_fields(&mut c.args, c.vault);
            fix_fields(&mut c.returns, false);
            for fl in c.args.values_mut().chain(c.returns.values_mut()) {
                fix_type(&mut fl.ty, &key);
            }
        }
        for e in f.events.values_mut() {
            fix_fields(&mut e.fields, false);
            for fl in e.fields.values_mut() {
                fix_type(&mut fl.ty, &key);
            }
        }
        for r in f.remotes.values_mut() {
            fix_tool(&mut r.requires);
            match r.kind {
                RemoteKind::Function => {
                    r.direction = None;
                    r.coalesce = None;
                }
                RemoteKind::Event => {
                    r.direction.get_or_insert(Direction::Both);
                    r.coalesce = None;
                    r.returns.clear();
                }
                RemoteKind::Unreliable => {
                    r.direction.get_or_insert(Direction::ClientToServer);
                    r.coalesce.get_or_insert(Coalesce::Latest);
                    r.returns.clear();
                }
            }
            if parse_rate(&r.rate).is_err() {
                r.rate = "5/s".to_string();
            }
            fix_fields(&mut r.args, false);
            fix_fields(&mut r.returns, false);
            for fl in r.args.values_mut().chain(r.returns.values_mut()) {
                fix_type(&mut fl.ty, &key);
            }
        }
        let node_names: BTreeSet<String> = f.nodes.keys().cloned().collect();
        for (i, n) in f.nodes.values_mut().enumerate() {
            if !path_ok(&n.path) {
                n.path = format!("{key}_{i}/{{id}}");
            }
            n.children.retain(|c| node_names.contains(c));
            n.props.retain(|name, _| {
                is_snake(name) && !["self", "super", "crate"].contains(&name.as_str())
            });
            for p in n.props.values_mut() {
                fix_type(&mut p.ty, &key);
                if n.visibility == Visibility::ServerOnly {
                    p.visibility = Visibility::ServerOnly;
                }
            }
        }
        for (name, e) in &mut f.errors {
            fix_fields(&mut e.fields, false);
            e.fields.retain(|_, fl| {
                parse_type(&fl.ty).is_ok_and(|t| matches!(t.ty, TypeRef::Scalar(_)))
            });
            e.fields
                .retain(|n, _| !["source", "backtrace"].contains(&n.as_str()));
            if e.message.trim().is_empty() {
                e.message = "it failed".to_string();
            }
            if e.next.trim().is_empty() {
                e.next = "try again".to_string();
            }
            let ok = placeholders(&e.message).is_ok_and(|names| {
                names.iter().all(|p| {
                    e.fields
                        .get(p)
                        .is_some_and(|fl| !fl.ty.ends_with('?') && fl.ty != "bytes")
                })
            });
            if !ok {
                e.message = e.message.replace(['{', '}'], "");
            }
            if e.message.trim().is_empty() {
                e.message = "it failed".to_string();
            }
            let code = e.code.clone().unwrap_or_else(|| format!("h7/{name}"));
            let builtin = ir::BUILTIN_ERRORS.iter().any(|(c, _, _)| *c == code);
            if !code.strip_prefix("h7/").is_some_and(is_snake)
                || builtin
                || !declared.insert(code.clone())
            {
                e.code = Some(format!("h7/{key}_{name}_{}", declared.len()));
                declared.insert(e.code.clone().unwrap_or_default());
            }
        }
    }
    for (_, f) in &mut files {
        for c in f.calls.values_mut() {
            let mut seen = BTreeSet::new();
            c.errors.retain(|code| {
                (declared.contains(code) || ir::BUILTIN_ERRORS.iter().any(|(b, _, _)| b == code))
                    && seen.insert(code.clone())
            });
        }
    }
    files
}

// ---------------------------------------------------------------- oracles

/// Everything after parsing: no panic, and a schema that lowers and
/// validates must lock and generate, deterministically, with clean text.
/// Returns the valid IR and its fresh lock.
fn check_files(files: Vec<(String, SchemaFile)>) -> Option<(Ir, Lock)> {
    let ir = ir::lower(&files).ok()?;
    let problems = validate::validate(&ir);
    // Every problem names a file the schema has (or the lock).
    let names: BTreeSet<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
    for p in &problems {
        assert!(
            names.contains(p.file.as_str()),
            "problem in unknown file: {p}"
        );
    }
    if !problems.is_empty() {
        return None;
    }
    let fresh = lock::check(&ir, &Lock::default())
        .unwrap_or_else(|d| panic!("a valid schema must lock from nothing: {d:#?}"));
    assert_eq!(
        lock::check(&ir, &fresh),
        Ok(fresh.clone()),
        "locking is not a fixpoint"
    );
    let rendered = lock::render(&fresh).unwrap();
    assert_eq!(
        lock::parse("fields.lock", &rendered).unwrap(),
        fresh,
        "the lock does not round-trip:\n{rendered}"
    );
    let mut locked = ir.clone();
    lock::apply(&mut locked, &fresh);
    let opts = RustOptions { luau: true };
    let out = generate::outputs(&locked, &opts).unwrap_or_else(|e| {
        panic!(
            "a valid schema must generate: {}\n{files:#?}",
            generate::render_error(&e)
        )
    });
    clean_text(&out);
    Some((locked, fresh))
}

/// Generated files use LF only, and no prose may carry a line break that
/// a comment or a table row does not expect: a CR or U+2028/U+2029 ends a
/// `//` comment in TS, a `--` comment in Luau and a row in Markdown.
fn clean_text(out: &[h7_services_gen::emit::OutFile]) {
    for f in out {
        for (i, line) in f.contents.split('\n').enumerate() {
            let bad = line
                .chars()
                .find(|c| matches!(c, '\r' | '\u{2028}' | '\u{2029}'));
            assert!(
                bad.is_none(),
                "{} line {} holds {:?}: {line:?}",
                f.path,
                i + 1,
                bad
            );
        }
    }
}

/// A lock only grows: every number it held is still held, by the same name
/// (live or retired), and no number is held twice.
fn lock_invariants(old: &Lock, new: &Lock) {
    for (tables_old, tables_new) in [(&old.messages, &new.messages), (&old.enums, &new.enums)] {
        for (full, o) in tables_old {
            let n = tables_new
                .get(full)
                .unwrap_or_else(|| panic!("{full} left the lock"));
            for (name, num) in o.live.iter().chain(&o.retired) {
                let now = n.live.get(name).or_else(|| n.retired.get(name));
                assert_eq!(now, Some(num), "{full}.{name} lost number {num}");
            }
        }
        for (full, n) in tables_new {
            let mut seen = BTreeMap::new();
            for (name, num) in n.live.iter().chain(&n.retired) {
                if let Some(prev) = seen.insert(*num, name) {
                    panic!("{full}: number {num} held by {prev} and {name}");
                }
            }
            for k in n.live.keys() {
                assert!(!n.retired.contains_key(k), "{full}.{k} is live and retired");
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, max_shrink_iters: 2048, ..ProptestConfig::default() })]

    /// Generated schemas: the pipeline never panics, and whatever validates
    /// locks, generates protos that compile and Rust that parses, and text
    /// with no stray line breaks.
    #[test]
    fn generated_schemas_validate_or_generate(files in schema()) {
        check_files(files);
    }

    /// The same, on schemas pushed toward validity, so most cases emit.
    #[test]
    fn repaired_schemas_generate(files in schema().prop_map(repair)) {
        check_files(files);
    }

    /// A schema change checked against an older lock: the lock keeps every
    /// number it had, and the reserved numbers it implies still generate.
    #[test]
    fn locks_survive_schema_changes(a in schema().prop_map(repair), b in schema().prop_map(repair)) {
        let Some((_, la)) = check_files(a) else { return Ok(()) };
        let Ok(ir_b) = ir::lower(&b) else { return Ok(()) };
        if !validate::validate(&ir_b).is_empty() {
            return Ok(());
        }
        if let Ok(lb) = lock::check(&ir_b, &la) {
            lock_invariants(&la, &lb);
            prop_assert_eq!(lock::check(&ir_b, &lb), Ok(lb.clone()), "not a fixpoint");
            let mut locked = ir_b.clone();
            lock::apply(&mut locked, &lb);
            for m in locked.services.iter().flat_map(|s| &s.messages) {
                for f in &m.fields {
                    prop_assert!(!m.reserved.contains(&f.n), "{}.{} uses reserved {}", m.full, f.name, f.n);
                }
            }
            for e in locked.services.iter().flat_map(|s| &s.enums) {
                for v in &e.values {
                    prop_assert!(!e.reserved.contains(&v.n), "{}.{} uses reserved {}", e.full, v.name, v.n);
                }
            }
            if let Err(e) = generate::outputs(&locked, &RustOptions { luau: true }) {
                prop_assert!(false, "a locked change must generate: {}", generate::render_error(&e));
            }
        }
    }
}

// ------------------------------------------- regressions the fuzzers found

/// The whole pipeline on TOML text, with a fresh lock.
fn generate_text(body: &str) -> Vec<h7_services_gen::emit::OutFile> {
    let text = format!("[service]\nname = \"T\"\nkey = \"t\"\nversion = \"1.0.0\"\n{body}");
    let f = load::parse_str("t.toml", &text).unwrap();
    let mut ir = ir::lower(&[f]).unwrap();
    assert_eq!(validate::validate(&ir), vec![]);
    let l = lock::check(&ir, &Lock::default()).unwrap();
    lock::apply(&mut ir, &l);
    generate::outputs(&ir, &RustOptions { luau: true })
        .unwrap_or_else(|e| panic!("{}", generate::render_error(&e)))
}

fn file<'a>(out: &'a [h7_services_gen::emit::OutFile], path: &str) -> &'a str {
    &out.iter().find(|f| f.path == path).unwrap().contents
}

/// A lone CR in an error's doc reached a `///` line of the errors enum,
/// which syn (and rustc) refuse: a valid schema failed to generate.
#[test]
fn an_error_doc_with_a_lone_cr_generates() {
    let out = generate_text(
        "doc = \"t\"\n[calls.get]\nerrors = [\"h7/gone\"]\n[errors.gone]\ndoc = \"first\\rsecond\"\nmessage = \"it is gone\"\nnext = \"look again\"\n",
    );
    clean_text(&out);
    assert!(file(&out, "rust/services.rs").contains("/// second"));
}

/// U+2028 (or a lone CR) in the service doc ended the TS header's `//`
/// comment, so the rest of the doc's first line was read as code.
#[test]
fn a_line_separator_in_a_doc_stays_inside_its_comment() {
    for sep in ["\\u2028", "\\u2029", "\\r"] {
        let out = generate_text(&format!(
            "doc = \"Sums.{sep}export const pwned = 1;\"\n[calls.get]\ndoc = \"Gets.{sep}local pwned = 1\"\n"
        ));
        clean_text(&out);
        for f in &out {
            for line in f.contents.lines() {
                let t = line.trim_start();
                if t.contains("pwned") {
                    assert!(
                        ["//", "/*", "*", "--", "#"]
                            .iter()
                            .any(|c| t.starts_with(c))
                            || !f.path.ends_with(".ts") && !f.path.ends_with(".luau"),
                        "{}: {line:?} is outside a comment",
                        f.path
                    );
                }
            }
        }
    }
}

/// A lone CR in an error's message or next step split its row of the
/// Markdown error table.
#[test]
fn a_lone_cr_in_an_error_message_keeps_its_table_row() {
    let out = generate_text(
        "doc = \"t\"\n[errors.gone]\nmessage = \"it is\\rgone\"\nnext = \"look\\ragain\"\n",
    );
    clean_text(&out);
    let row = file(&out, "docs/errors.md")
        .lines()
        .find(|l| l.contains("h7/gone"))
        .unwrap()
        .to_string();
    assert!(
        row.contains("it is") && row.contains("gone") && row.contains("again"),
        "{row}"
    );
}

/// Problems validation reports for one service body.
fn problems_of(body: &str) -> Vec<String> {
    let text =
        format!("[service]\nname = \"T\"\nkey = \"t\"\nversion = \"1.0.0\"\ndoc = \"t\"\n{body}");
    let f = load::parse_str("t.toml", &text).unwrap();
    validate::validate(&ir::lower(&[f]).unwrap())
        .iter()
        .map(ToString::to_string)
        .collect()
}

/// A call or remote named `self`, `super` or `crate` validated, then the
/// Rust emitter wrote `fn r#self` (no such raw identifier) and failed.
/// An error named `self` became the variant `Self`, a type or enum named
/// `Self` the struct `Self`.
#[test]
fn rust_keywords_without_a_raw_form_are_refused() {
    for kw in ["self", "super", "crate"] {
        for body in [
            format!("[calls.{kw}]\n"),
            format!("[remotes.{kw}]\nkind = \"function\"\nrate = \"1/s\"\n"),
            format!("[events.{kw}]\nvisibility = \"replicated\"\n"),
        ] {
            let p = problems_of(&body);
            assert!(
                p.iter().any(|p| p.contains("Rust keyword")),
                "{body}: {p:?}"
            );
        }
    }
    let p = problems_of(
        "[calls.get]\nerrors = [\"h7/self\"]\n[errors.self]\nmessage = \"m\"\nnext = \"n\"\n",
    );
    assert!(
        p.iter()
            .any(|p| p.contains("errors.self") && p.contains("Rust keyword")),
        "{p:?}"
    );
    let p = problems_of("[types.Self]\n");
    assert!(
        p.iter()
            .any(|p| p.contains("types.Self") && p.contains("Rust keyword")),
        "{p:?}"
    );
    let p = problems_of("[enums.Self]\nvalues = { a = 1 }\n");
    assert!(
        p.iter()
            .any(|p| p.contains("enums.Self") && p.contains("Rust keyword")),
        "{p:?}"
    );
}

/// Enum numbers above i32::MAX validated (they are u32 in the schema) and
/// then failed in protox: Protobuf enum numbers are int32.
#[test]
fn enum_numbers_stay_in_int32() {
    let p = problems_of("[enums.Phase]\nvalues = { a = 2147483648 }\n");
    assert!(
        p.iter()
            .any(|p| p.contains("enums.Phase.values.a") && p.contains("2147483647")),
        "{p:?}"
    );
    let out = generate_text("doc = \"t\"\n[enums.Phase]\nvalues = { a = 2147483647 }\n");
    assert!(file(&out, "proto/h7/svc/t.proto").contains("2147483647"));
}

#[test]
fn services_that_import_each_other_are_refused() {
    let svc = |key: &str, body: &str| {
        let name = key.to_uppercase();
        load::parse_str(
            &format!("{key}.toml"),
            &format!("[service]\nname = \"{name}\"\nkey = \"{key}\"\nversion = \"1.0.0\"\ndoc = \"d\"\n{body}"),
        )
        .unwrap()
    };
    let three = [
        svc("a", "[types.X.fields]\ny = { n = 1, type = \"b.Y?\" }\n"),
        svc(
            "b",
            "[types.Y.fields]\nz = { n = 1, type = \"list<c.Z>\" }\n",
        ),
        svc(
            "c",
            "[types.Z.fields]\nx = { n = 1, type = \"map<string, a.X>\" }\n",
        ),
    ];
    let p: Vec<String> = validate::validate(&ir::lower(&three).unwrap())
        .iter()
        .map(ToString::to_string)
        .collect();
    for at in [
        "a.toml: types.X.fields.y",
        "b.toml: types.Y.fields.z",
        "c.toml: types.Z.fields.x",
    ] {
        assert!(
            p.iter()
                .any(|p| p.starts_with(at) && p.contains("cannot cycle")),
            "{at}: {p:?}"
        );
    }
    // One way is fine.
    let one_way = [
        svc("a", "[types.X.fields]\ny = { n = 1, type = \"b.Y?\" }\n"),
        svc("b", "[types.Y.fields]\nz = { n = 1, type = \"string\" }\n"),
    ];
    assert_eq!(validate::validate(&ir::lower(&one_way).unwrap()), vec![]);
}

/// A `map<string, Enum>` field named with a Rust keyword validated and
/// emitted, then prost-derive panicked compiling it:
/// `"get_r#type"` is not a valid identifier. Found by compiling the Rust
/// generated for random valid schemas.
#[test]
fn a_map_of_enums_under_a_keyword_name_is_refused() {
    for kw in ["type", "match", "async", "gen", "try", "ref"] {
        let p = problems_of(&format!(
            "[enums.Phase]\nvalues = {{ a = 1 }}\n[types.Holder.fields]\n{kw} = {{ n = 1, type = \"map<string, Phase>\" }}\n"
        ));
        assert!(
            p.iter()
                .any(|p| p.contains(&format!("types.Holder.fields.{kw}"))
                    && p.contains("map of enums")),
            "{kw}: {p:?}"
        );
    }
    // A keyword is fine for every other shape prost derives.
    for ty in [
        "Phase",
        "Phase?",
        "list<Phase>",
        "map<string, string>",
        "string?",
    ] {
        let p = problems_of(&format!(
            "[enums.Phase]\nvalues = {{ a = 1 }}\n[types.Holder.fields]\ntype = {{ n = 1, type = \"{ty}\" }}\n"
        ));
        assert!(p.is_empty(), "{ty}: {p:?}");
    }
}
