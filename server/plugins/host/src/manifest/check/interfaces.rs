//! What a provider of a named interface must have (plugin API v3 13.2).
//!
//! - a mount interface (`picker`): the code makes the mount it names, as
//!   `UI:Mount({ Id = "picker", ... })`;
//! - an export interface: `[exports]`, and an `Exports` type in
//!   `src/exports.luau` with every field of the interface's `Interface`
//!   type.
//!
//! What the lints cannot see (a mount id built at run time) passes, as
//! the other lints do.

use std::collections::BTreeSet;
use std::path::Path;

use h7_errors::codes;

use super::lex::{Tok, Token, lex};
use crate::interfaces::{EXPORT_TYPE, INTERFACES, Interface, Kind, provided};
use crate::manifest::Manifest;
use crate::manifest::problem::Problem;

/// The problems of the plugin in `dir` (manifest `m`) with what it
/// provides. `mounts` is what its code makes, `None` when not all of it
/// is known.
pub(super) fn check(dir: &Path, m: &Manifest, mounts: Option<&BTreeSet<String>>) -> Vec<Problem> {
    if m.provides.is_empty() {
        return Vec::new();
    }
    let exports = std::fs::read_to_string(dir.join("src").join("exports.luau")).ok();
    check_with(INTERFACES, m, mounts, exports.as_deref())
}

/// [`check`] against the interfaces `defs`, with the provider's
/// `src/exports.luau` text in `exports`.
pub(crate) fn check_with(
    defs: &[Interface],
    m: &Manifest,
    mounts: Option<&BTreeSet<String>>,
    exports: Option<&str>,
) -> Vec<Problem> {
    let mut out = Vec::new();
    for (name, version) in &m.provides {
        // An interface H7 does not define is the manifest check's problem.
        let Some(def) = provided(defs, name, version) else {
            continue;
        };
        let key = vec!["provides".to_string(), name.clone()];
        let problem = |message: String| {
            Problem::core(&m.name, codes::MANIFEST_INVALID, message).with_key(key.clone())
        };
        match def.kind {
            Kind::Mount(id) => {
                if mounts.is_some_and(|made| !made.contains(id)) {
                    out.push(problem(format!(
                        "[provides] {name} is drawn in a mount named {id:?}, and the code \
                         makes none: add UI:Mount({{ Id = {id:?}, ... }})"
                    )));
                }
            }
            Kind::Export => {
                if m.exports.is_none() {
                    out.push(problem(format!(
                        "[provides] {name} is an export interface: add [exports] version and \
                         its functions to src/exports.luau"
                    )));
                    continue;
                }
                let want = type_fields(def.types, EXPORT_TYPE).unwrap_or_default();
                // No Exports type is the layout check's problem.
                let Some(have) = exports.and_then(|src| type_fields(src, "Exports")) else {
                    continue;
                };
                let missing: Vec<&str> = want
                    .iter()
                    .filter(|f| !have.contains(*f))
                    .map(String::as_str)
                    .collect();
                if !missing.is_empty() {
                    out.push(problem(format!(
                        "[provides] {name} {}.{} needs {} in the Exports type of \
                         src/exports.luau",
                        def.major,
                        def.minor,
                        missing.join(", ")
                    )));
                }
            }
        }
    }
    out
}

/// The field names of the table type `name` that `src` declares
/// (`type <name> = { ... }` or `export type <name> = { ... }`), at the top
/// level of its braces. `None` when `src` declares no such table type.
pub(crate) fn type_fields(src: &str, name: &str) -> Option<BTreeSet<String>> {
    let t = lex(src);
    let tok_name = |i: usize| match t.get(i) {
        Some(Token {
            tok: Tok::Name(n), ..
        }) => Some(n.as_str()),
        _ => None,
    };
    let op = |i: usize, o: &str| matches!(t.get(i), Some(Token { tok: Tok::Op(x), .. }) if x == o);
    let start = (0..t.len()).find(|&i| {
        tok_name(i) == Some("type") && tok_name(i + 1) == Some(name) && op(i + 2, "=")
    })?;
    let open = start + 3;
    if !op(open, "{") {
        return None;
    }
    let mut fields = BTreeSet::new();
    let mut depth = 0usize;
    let mut i = open;
    while i < t.len() {
        if op(i, "{") || op(i, "(") || op(i, "[") {
            depth += 1;
        } else if op(i, "}") || op(i, ")") || op(i, "]") {
            depth -= 1;
            if depth == 0 {
                return Some(fields);
            }
        } else if depth == 1 && (op(i - 1, "{") || op(i - 1, ",") || op(i - 1, ";")) {
            // `Name: T`, or `read Name: T`.
            let at = match tok_name(i) {
                Some("read" | "write") if tok_name(i + 1).is_some() => i + 1,
                _ => i,
            };
            if let Some(field) = tok_name(at)
                && op(at + 1, ":")
            {
                fields.insert(field.to_string());
            }
        }
        i += 1;
    }
    Some(fields)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn fields_are_the_top_level_keys_of_the_table_type() {
        let src = "--!strict\n-- A note.\nexport type Exports = {\n\tBranch: (self: any, n: number) -> string,\n\tread Limit: number;\n\tNested: { Inner: string },\n}\ntype Other = { X: number }\n";
        let fields = type_fields(src, "Exports").unwrap();
        assert_eq!(
            fields.iter().map(String::as_str).collect::<Vec<_>>(),
            ["Branch", "Limit", "Nested"]
        );
        assert_eq!(type_fields(src, "Other").unwrap().len(), 1);
        assert!(type_fields(src, "Missing").is_none());
    }

    /// An export interface for the tests: H7 defines none yet.
    const STATUS: Interface = Interface {
        name: "status",
        major: 1,
        minor: 0,
        kind: Kind::Export,
        types: "export type Interface = {\n\tBranch: () -> string,\n\tDirty: () -> boolean,\n}\n",
    };

    fn provider(name: &str, version: (u64, u64), exports: bool) -> Manifest {
        let toml = "schema = 4\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"d\"\n";
        let mut m = crate::manifest::parse(toml, "plugin.toml").unwrap();
        m.provides.insert(
            name.to_string(),
            semver::Version::new(version.0, version.1, 0),
        );
        if exports {
            m.exports = Some(crate::manifest::Exports {
                version: Some(semver::Version::new(1, 0, 0)),
                ..Default::default()
            });
        }
        m
    }

    fn messages(problems: &[Problem]) -> Vec<String> {
        problems.iter().map(|p| p.message.clone()).collect()
    }

    #[test]
    fn an_export_provider_needs_every_function_of_the_interface() {
        let m = provider("status", (1, 0), true);
        let full = "export type Exports = {\n\tBranch: () -> string,\n\tDirty: () -> boolean,\n}\n";
        assert!(check_with(&[STATUS], &m, None, Some(full)).is_empty());
        let short = "export type Exports = {\n\tBranch: () -> string,\n}\n";
        let problems = check_with(&[STATUS], &m, None, Some(short));
        assert_eq!(problems.len(), 1, "{:?}", messages(&problems));
        assert!(
            problems[0].message.contains("needs Dirty"),
            "{}",
            problems[0].message
        );
        assert_eq!(problems[0].key, ["provides", "status"]);
        // No [exports] at all.
        let m = provider("status", (1, 0), false);
        let problems = check_with(&[STATUS], &m, None, None);
        assert!(
            problems[0].message.contains("add [exports]"),
            "{:?}",
            messages(&problems)
        );
    }

    #[test]
    fn a_picker_provider_needs_a_picker_mount() {
        let m = provider("picker", (1, 0), false);
        let none = BTreeSet::new();
        let problems = check_with(INTERFACES, &m, Some(&none), None);
        assert_eq!(problems.len(), 1, "{:?}", messages(&problems));
        assert!(
            problems[0].message.contains("Id = \"picker\""),
            "{}",
            problems[0].message
        );
        let made = BTreeSet::from(["picker".to_string()]);
        assert!(check_with(INTERFACES, &m, Some(&made), None).is_empty());
        // A mount id built at run time is not judged.
        assert!(check_with(INTERFACES, &m, None, None).is_empty());
    }

    #[test]
    fn the_picker_file_declares_its_event_types() {
        let picker = INTERFACES.iter().find(|i| i.name == "picker").unwrap();
        let shown = type_fields(picker.types, "PickerShown").unwrap();
        assert!(
            shown.contains("Prompt") && shown.contains("Choices"),
            "{shown:?}"
        );
    }
}
