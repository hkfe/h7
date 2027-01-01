#![allow(clippy::expect_used, clippy::unwrap_used)]

//! The generated `BUILTIN`, `RENAMED` and `RETIRED` (error codes spec 7.3)
//! against Appendix B of the spec, copied out into
//! `tests/fixtures/appendix_b.txt`.

use std::collections::{BTreeMap, BTreeSet};

use h7_errors::{BUILTIN, Code, RENAMED, RETIRED, Registry, codes, renamed, retired, rules};

struct AppendixB {
    /// Code to (class, severity, fixer, retry, show).
    live: BTreeMap<String, [String; 5]>,
    /// Old name to code.
    renamed: BTreeMap<String, String>,
    /// Code to what replaced it, if anything.
    retired: BTreeMap<String, Option<String>>,
}

fn appendix_b() -> AppendixB {
    let text = include_str!("../fixtures/appendix_b.txt");
    let mut b = AppendixB {
        live: BTreeMap::new(),
        renamed: BTreeMap::new(),
        retired: BTreeMap::new(),
    };
    for line in text.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            [] | ["#", ..] => {}
            ["live", code, keys @ ..] => {
                let keys: [String; 5] = keys
                    .iter()
                    .map(|k| k.to_string())
                    .collect::<Vec<_>>()
                    .try_into()
                    .unwrap();
                b.live.insert(code.to_string(), keys);
            }
            ["renamed", old, new] => {
                b.renamed.insert(old.to_string(), new.to_string());
            }
            ["retired", code, by] => {
                let by = (*by != "-").then(|| by.to_string());
                b.retired.insert(code.to_string(), by);
            }
            _ => panic!("not a fixture line: {line}"),
        }
    }
    b
}

#[test]
fn builtin_holds_every_live_code_of_appendix_b_with_its_class_keys() {
    let b = appendix_b();
    assert_eq!(b.live.len(), 352);
    let reg = Registry::builtin();
    for (code, [class, severity, fixer, retry, show]) in &b.live {
        let spec = reg
            .by_text(code)
            .unwrap_or_else(|| panic!("{code} is not in BUILTIN"));
        assert_eq!(spec.code.as_str(), code);
        let have = [
            spec.class.as_str(),
            spec.severity.as_str(),
            spec.fixer.as_str(),
            spec.retry.as_str(),
            spec.show.as_str(),
        ];
        assert_eq!(
            have,
            [class, severity, fixer, retry, show].map(String::as_str),
            "{code}"
        );
    }
}

#[test]
fn no_code_is_in_builtin_twice() {
    let mut seen = BTreeSet::new();
    for spec in BUILTIN {
        assert!(seen.insert(spec.code), "{} twice", spec.code);
    }
    assert!(Registry::from_parts(&[BUILTIN]).is_ok());
}

#[test]
fn the_two_classes_the_owner_set_hold() {
    let reg = Registry::builtin();
    let git = reg.get(codes::GIT_FAILED).unwrap();
    assert_eq!(
        (git.class.as_str(), git.show.as_str()),
        ("state", "message")
    );
    let tools = reg.get(codes::TOOLS_FAILED).unwrap();
    assert_eq!(
        (tools.class.as_str(), tools.fixer.as_str()),
        ("plugin", "author")
    );
}

#[test]
fn every_spec_follows_the_rules_and_closes_its_holes() {
    for spec in BUILTIN {
        assert_eq!(spec.broken_rules(), vec![], "{}", spec.code);
        for text in [spec.message, spec.next, spec.fix] {
            let holes = rules::holes(text).unwrap_or_else(|e| panic!("{}: {e:?}", spec.code));
            for hole in holes {
                assert!(spec.fields.contains(&hole), "{}: {{{hole}}}", spec.code);
            }
        }
        assert!(
            !spec.title.is_empty() && !spec.doc.is_empty(),
            "{}",
            spec.code
        );
    }
}

#[test]
fn retired_holds_the_29_codes_of_the_0_5_api() {
    let b = appendix_b();
    assert_eq!(RETIRED.len(), 29);
    for r in RETIRED {
        let by = b
            .retired
            .get(r.code)
            .unwrap_or_else(|| panic!("{} is not retired in Appendix B", r.code));
        assert_eq!(
            r.replaced_by.as_ref().map(Code::as_str),
            by.as_deref(),
            "{}",
            r.code
        );
        assert_eq!(r.release, "0.6.0");
        assert!(!r.doc.is_empty(), "{}", r.code);
        assert!(Registry::builtin().by_text(r.code).is_none(), "{}", r.code);
        assert_eq!(retired(r.code), Some(r));
    }
}

#[test]
fn every_rename_resolves_until_0_7_0() {
    let b = appendix_b();
    assert_eq!(RENAMED.len(), 69);
    let reg = Registry::builtin();
    for r in RENAMED {
        assert_eq!(
            b.renamed.get(r.old).map(String::as_str),
            Some(r.new.as_str()),
            "{}",
            r.old
        );
        assert_eq!(r.alias_until, "0.7.0", "{}", r.old);
        assert!(r.resolves(), "{} resolves in this build", r.old);
        assert!(!r.resolves_in("0.7.0"), "{}", r.old);
        assert_eq!(renamed(r.old), Some(r));
        assert!(reg.by_text(r.new.as_str()).is_some(), "{}", r.new);
    }
}

#[test]
fn an_old_name_finds_the_code_that_took_it_over() {
    let reg = Registry::builtin();
    let spec = reg.by_text("h7/limited").unwrap();
    assert_eq!(spec.code, codes::BACKEND_LIMITED);
    // A raise site that still uses the old name gets the new code's spec.
    assert_eq!(reg.get(codes::legacy::LIMITED), Some(spec));
    // The second namespace has no constant, but its names resolve too.
    assert_eq!(
        reg.by_text("h7::gen::io").map(|s| s.code),
        Some(codes::GEN_IO)
    );
}

/// The seven codes that had two texts (the hand registry and the plugin
/// host's `core_errors.toml`) have one spec each.
#[test]
fn the_merged_codes_have_one_spec_each() {
    for code in [
        "h7/config_invalid",
        "h7/manifest_invalid",
        "h7/manifest_needs_migrate",
        "h7/plugin_dep_missing",
        "h7/plugin_lazy_lasting",
        "h7/plugin_runs_parked",
        "h7/plugin_service_undeclared",
    ] {
        let n = BUILTIN.iter().filter(|s| s.code.as_str() == code).count();
        assert_eq!(n, 1, "{code}");
    }
}

#[test]
fn every_constant_holds_its_code() {
    assert_eq!(codes::WIRE_BUSY.as_str(), "h7/wire_busy");
    assert_eq!(codes::INTERNAL.as_str(), "h7/internal");
    assert_eq!(codes::legacy::LIMITED.as_str(), "h7/limited");
    for spec in BUILTIN {
        assert_eq!(spec.since, "0.6.0", "{}", spec.code);
    }
}
