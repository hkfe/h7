#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::collections::BTreeMap;

use h7_services_gen::lock::{self, Lock};
use h7_services_gen::{ir, load};

const HEAD: &str = "[service]\nname = \"T\"\nkey = \"t\"\nversion = \"1.0.0\"\ndoc = \"t\"\n";
const V1: &str =
    "[types.A.fields]\nx = { n = 1, type = \"string\" }\ny = { n = 2, type = \"u32\" }\n";

fn ir_of(body: &str) -> ir::Ir {
    let f = load::parse_str("t.toml", &format!("{HEAD}{body}")).unwrap();
    ir::lower(&[f]).unwrap()
}

fn v1() -> Lock {
    lock::check(&ir_of(V1), &Lock::default()).unwrap()
}

fn map(pairs: &[(&str, u32)]) -> BTreeMap<String, u32> {
    pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
}

#[test]
fn a_fresh_lock_records_every_number() {
    let a = &v1().messages["h7.svc.t.A"];
    assert_eq!(a.live, map(&[("x", 1), ("y", 2)]));
    assert!(a.retired.is_empty());
    assert_eq!(a.types["x"], "string");
    assert_eq!(a.types["y"], "u32");
}

#[test]
fn field_types_are_locked() {
    let with_y = |t: &str| {
        format!(
            "[types.A.fields]\nx = {{ n = 1, type = \"string\" }}\ny = {{ n = 2, type = \"{t}\" }}\n"
        )
    };
    for bad in ["u64", "list<u32>", "string"] {
        let d = lock::check(&ir_of(&with_y(bad)), &v1()).unwrap_err();
        assert_eq!(d[0].path, "types.A.fields.y");
        assert!(d[0].message.contains("was `u32`"), "{}", d[0]);
    }
    let optional = lock::check(&ir_of(&with_y("u32?")), &v1()).unwrap();
    assert_eq!(optional.messages["h7.svc.t.A"].types["y"], "u32?");
    let d = lock::check(&ir_of(&with_y("u32")), &optional).unwrap_err();
    assert!(d[0].message.contains("was `u32?`"), "{}", d[0]);
}

#[test]
fn removing_a_field_retires_its_number() {
    let only_x = "[types.A.fields]\nx = { n = 1, type = \"string\" }\n";
    let l2 = lock::check(&ir_of(only_x), &v1()).unwrap();
    assert_eq!(l2.messages["h7.svc.t.A"].retired, map(&[("y", 2)]));
    let mut ir = ir_of(only_x);
    lock::apply(&mut ir, &l2);
    assert_eq!(ir.services[0].message("A").unwrap().reserved, vec![2]);
    assert_eq!(lock::check(&ir_of(only_x), &l2).unwrap(), l2);
}

#[test]
fn numbers_are_never_reused() {
    let d = lock::check(&ir_of("[types.A.fields]\nx = { n = 1, type = \"string\" }\nz = { n = 2, type = \"string?\" }\n"), &v1()).unwrap_err();
    assert_eq!(d[0].path, "types.A.fields.z");
    assert!(d[0].message.contains("was used by `y`"), "{}", d[0]);
}

#[test]
fn renumbering_is_refused() {
    let d = lock::check(
        &ir_of(
            "[types.A.fields]\nx = { n = 3, type = \"string\" }\ny = { n = 2, type = \"u32\" }\n",
        ),
        &v1(),
    )
    .unwrap_err();
    assert!(d[0].message.contains("was number 1"), "{}", d[0]);
}

#[test]
fn new_fields_of_locked_messages_are_optional() {
    let add = |t: &str| format!("{V1}w = {{ n = 3, type = \"{t}\" }}\n");
    let d = lock::check(&ir_of(&add("string")), &v1()).unwrap_err();
    assert!(d[0].message.contains("must be optional"), "{}", d[0]);
    assert!(lock::check(&ir_of(&add("string?")), &v1()).is_ok());
    assert!(lock::check(&ir_of(&add("list<string>")), &v1()).is_ok());
    assert!(
        lock::check(
            &ir_of(&format!(
                "{V1}[types.B.fields]\nq = {{ n = 1, type = \"string\" }}\n"
            )),
            &v1()
        )
        .is_ok()
    );
}

#[test]
fn retired_names_come_back_only_with_their_number() {
    let only_x = "[types.A.fields]\nx = { n = 1, type = \"string\" }\n";
    let l2 = lock::check(&ir_of(only_x), &v1()).unwrap();
    let back = lock::check(
        &ir_of(
            "[types.A.fields]\nx = { n = 1, type = \"string\" }\ny = { n = 2, type = \"u32?\" }\n",
        ),
        &l2,
    )
    .unwrap();
    assert_eq!(back.messages["h7.svc.t.A"].live, map(&[("x", 1), ("y", 2)]));
    assert!(back.messages["h7.svc.t.A"].retired.is_empty());
    let d = lock::check(
        &ir_of(
            "[types.A.fields]\nx = { n = 1, type = \"string\" }\ny = { n = 5, type = \"u32?\" }\n",
        ),
        &l2,
    )
    .unwrap_err();
    assert!(d[0].message.contains("retired as number 2"), "{}", d[0]);
}

#[test]
fn removed_messages_keep_their_numbers() {
    let l2 = lock::check(&ir_of(""), &v1()).unwrap();
    let a = &l2.messages["h7.svc.t.A"];
    assert!(a.live.is_empty());
    assert_eq!(a.retired, map(&[("x", 1), ("y", 2)]));
}

#[test]
fn enums_are_locked_too() {
    let l1 = lock::check(
        &ir_of("[enums.E]\nvalues = { a = 1, b = 2 }\n"),
        &Lock::default(),
    )
    .unwrap();
    let d = lock::check(&ir_of("[enums.E]\nvalues = { a = 1, c = 2 }\n"), &l1).unwrap_err();
    assert_eq!(d[0].path, "enums.E.values.c");
    assert!(d[0].message.contains("used by `b`"), "{}", d[0]);
}

#[test]
fn the_lock_round_trips_as_toml() {
    let l = v1();
    let text = lock::render(&l).unwrap();
    assert!(text.starts_with(lock::LOCK_HEADER));
    assert_eq!(lock::parse("fields.lock", &text).unwrap(), l);
    assert_eq!(
        lock::read(std::path::Path::new("no/such/fields.lock")).unwrap(),
        Lock::default()
    );
}

#[test]
fn the_sample_lock_is_current() {
    let ir = common::sample_ir();
    let fresh = lock::check(&ir, &Lock::default()).unwrap();
    common::golden(
        "fixtures/sample/fields.lock",
        &lock::render(&fresh).unwrap(),
    );
    let on_disk = lock::read(&common::fixtures().join("sample/fields.lock")).unwrap();
    assert_eq!(lock::check(&ir, &on_disk).unwrap(), on_disk);
}

const MERGED: &str = "[messages.\"h7.svc.t.A\"]\nlive = { x = 1, w = 3 }\nretired = { z = 3 }\ntypes = { x = \"string\", w = \"string?\", z = \"string?\" }\n";

#[test]
fn a_lock_that_reuses_a_number_is_refused() {
    let bad = lock::parse("fields.lock", MERGED).unwrap();
    let schema =
        "[types.A.fields]\nx = { n = 1, type = \"string\" }\nw = { n = 3, type = \"string?\" }\n";
    let d = lock::check(&ir_of(schema), &bad).unwrap_err();
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].file, "fields.lock");
    assert_eq!(d[0].path, "messages.h7.svc.t.A");
    assert!(
        d[0].message
            .contains("number 3 is held by `w` and retired `z`"),
        "{}",
        d[0]
    );
}

#[test]
fn a_name_both_live_and_retired_is_refused() {
    let bad = lock::parse(
        "fields.lock",
        "[enums.\"h7.svc.t.E\"]\nlive = { a = 1 }\nretired = { a = 2 }\n",
    )
    .unwrap();
    let d = lock::check(&ir_of("[enums.E]\nvalues = { a = 1 }\n"), &bad).unwrap_err();
    assert_eq!(d[0].path, "enums.h7.svc.t.E");
    assert!(
        d[0].message.contains("`a` is both live and retired"),
        "{}",
        d[0]
    );
}

#[test]
fn a_message_field_without_a_type_is_refused() {
    let bad = lock::parse(
        "fields.lock",
        "[messages.\"h7.svc.t.A\"]\nlive = { x = 1, y = 2 }\ntypes = { x = \"string\" }\n",
    )
    .unwrap();
    let d = lock::check(&ir_of(V1), &bad).unwrap_err();
    assert!(d[0].message.contains("`y` has no type"), "{}", d[0]);
}

#[test]
fn retired_fields_come_back_optional() {
    let only_x = "[types.A.fields]\nx = { n = 1, type = \"string\" }\n";
    let l2 = lock::check(&ir_of(only_x), &v1()).unwrap();
    let d = lock::check(&ir_of(V1), &l2).unwrap_err();
    assert_eq!(d[0].path, "types.A.fields.y");
    assert!(d[0].message.contains("must be optional"), "{}", d[0]);
}

#[test]
fn enum_values_retire_and_are_reserved() {
    let l1 = lock::check(
        &ir_of("[enums.E]\nvalues = { a = 1, b = 2 }\n[enums.F]\nvalues = { p = 1 }\n"),
        &Lock::default(),
    )
    .unwrap();
    let only_a = "[enums.E]\nvalues = { a = 1 }\n";
    let l2 = lock::check(&ir_of(only_a), &l1).unwrap();
    assert_eq!(l2.enums["h7.svc.t.E"].retired, map(&[("b", 2)]));
    let f = &l2.enums["h7.svc.t.F"];
    assert!(f.live.is_empty());
    assert_eq!(f.retired, map(&[("p", 1)]));
    let mut ir = ir_of(only_a);
    lock::apply(&mut ir, &l2);
    assert_eq!(ir.services[0].enum_("E").unwrap().reserved, vec![2]);
}

#[test]
fn an_unknown_lock_key_is_a_toml_error() {
    let e = lock::parse(
        "fields.lock",
        "[messages.\"h7.svc.t.A\"]\nnumbers = { x = 1 }\n",
    )
    .unwrap_err();
    assert!(
        matches!(e, h7_services_gen::error::GenError::Toml { .. }),
        "{e:?}"
    );
}
