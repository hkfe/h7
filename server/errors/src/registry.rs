//! The error registry: every code H7 can show, with its class keys, title,
//! next step and docs. Every core code is declared in the schema
//! (`server/services/schema`, error codes spec 7.1); the generator writes
//! them, service codes included, into `gen/specs.rs` as [`BUILTIN`], and
//! the names that are no longer codes as [`RENAMED`] and [`RETIRED`].

use std::collections::BTreeMap;
use std::sync::OnceLock;

use crate::{
    Class, Code, Coded, ErrorDecl, Fixer, H7Error, Link, Retry, RuleError, Severity, Show,
};

pub use crate::generated::specs::{BUILTIN, RENAMED, RETIRED};

/// One declared error (error codes spec 6.1 and 7.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ErrorSpec {
    pub code: Code,
    /// The area it belongs to (`wire`, `core`, a service key).
    pub area: &'static str,
    /// A short, fixed line, always safe to show.
    pub title: &'static str,
    /// The text with `{field}` holes; empty when the raise site writes it.
    pub message: &'static str,
    /// What the person can do now; `{hole}`s are filled by
    /// [`ErrorSpec::next_with`].
    pub next: &'static str,
    /// What the fixer must change, when a plugin's author fixes it.
    pub fix: &'static str,
    /// Longer explanation for the docs.
    pub doc: &'static str,
    pub class: Class,
    pub severity: Severity,
    pub fixer: Fixer,
    pub retry: Retry,
    pub show: Show,
    /// The request itself was wrong, so whoever sent it fixes it.
    pub caller_fault: bool,
    /// How the SDK's link and attach loops treat it.
    pub link: Option<Link>,
    /// The fields that make two occurrences the same problem.
    pub once: &'static [&'static str],
    /// The values the raise site passes.
    pub fields: &'static [&'static str],
    /// The release it first appeared in.
    pub since: &'static str,
    /// The release that removes it.
    pub deprecated: Option<&'static str>,
    /// Old names it took over.
    pub replaces: &'static [&'static str],
}

/// A name another code took over (`replaces`). It resolves to that code
/// until `alias_until`; `h7 explain` knows it after that too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Renamed {
    pub old: &'static str,
    pub new: Code,
    pub since: &'static str,
    pub alias_until: &'static str,
}

/// A code that is gone. Its name is never used again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Retired {
    pub code: &'static str,
    pub release: &'static str,
    pub replaced_by: Option<Code>,
    /// One line about it, for `h7 explain`.
    pub doc: &'static str,
}

impl ErrorSpec {
    /// `next` with each `{key}` replaced by its value, in one pass: a
    /// value is never filled again, and a hole with no value stays as
    /// written.
    pub fn next_with(&self, args: &[(&str, &str)]) -> String {
        fill(self.next, args)
    }

    /// `message`, filled as [`ErrorSpec::next_with`] fills `next`.
    pub fn message_with(&self, args: &[(&str, &str)]) -> String {
        fill(self.message, args)
    }

    /// `fix` filled the same way as [`ErrorSpec::next_with`].
    pub fn fix_with(&self, args: &[(&str, &str)]) -> String {
        fill(self.fix, args)
    }

    /// An error with this code and its filled next step.
    pub fn error(&self, message: impl Into<String>, args: &[(&str, &str)]) -> H7Error {
        let error = H7Error::new(self.code, message);
        if self.next.is_empty() {
            error
        } else {
            error.with_next(self.next_with(args))
        }
    }

    /// The spec as the rules of error codes spec 6.7 read it.
    pub fn decl(&self) -> ErrorDecl<'static> {
        ErrorDecl {
            code: self.code.as_str(),
            area: self.area,
            class: self.class,
            severity: self.severity,
            fixer: self.fixer,
            retry: self.retry,
            show: self.show,
            caller_fault: self.caller_fault,
            link: self.link,
            message: self.message,
            next: self.next,
            fix: self.fix,
            fields: self.fields,
            once: self.once,
        }
    }

    /// Every rule of error codes spec 6.7 it breaks. Empty when it is sound.
    pub fn broken_rules(&self) -> Vec<RuleError> {
        crate::rules::check(&self.decl())
    }
}

/// `template` with each `{key}` replaced by its value, in one pass: a
/// value is never filled again, and a hole with no value stays as written.
pub fn fill(template: &str, args: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let value = after.find('}').and_then(|close| {
            let key = &after[..close];
            args.iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v, close))
        });
        match value {
            Some((value, close)) => {
                out.push_str(value);
                rest = &after[close + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

pub const REGISTRY_INVALID: Code = crate::codes::REGISTRY_INVALID;

/// `h7/internal`: a state H7 should never reach.
pub const INTERNAL: Code = crate::codes::INTERNAL;

/// This build's version. Only its release counts (`triple`), so
/// `0.7.0-dev` is already `0.7.0`.
const RELEASE: &str = env!("CARGO_PKG_VERSION");

/// `version` as (major, minor, patch), without a pre-release tag or build
/// metadata; a part that is not a number is 0.
fn triple(version: &str) -> (u64, u64, u64) {
    let core = version.split(['-', '+']).next().unwrap_or_default();
    let mut parts = core.split('.').map(|p| p.parse().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

/// The rename of `old`, if another code took that name over.
pub fn renamed(old: &str) -> Option<&'static Renamed> {
    RENAMED.iter().find(|r| r.old == old)
}

/// The retired code `code`, if it is one.
pub fn retired(code: &str) -> Option<&'static Retired> {
    RETIRED.iter().find(|r| r.code == code)
}

impl Renamed {
    /// Whether the old name still resolves in `release`: only before
    /// `alias_until`.
    pub fn resolves_in(&self, release: &str) -> bool {
        triple(release) < triple(self.alias_until)
    }

    /// Whether the old name still resolves in this build.
    pub fn resolves(&self) -> bool {
        self.resolves_in(RELEASE)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RegistryError {
    #[error("error code {0} is declared twice")]
    Duplicate(Code),
    #[error("the error registry is already installed")]
    AlreadyInstalled,
}

impl Coded for RegistryError {
    /// A duplicate is a schema mistake (`h7/registry_invalid`); a second
    /// [`install`] is a bug in H7 (`h7/internal`).
    fn code(&self) -> Code {
        match self {
            RegistryError::Duplicate(_) => REGISTRY_INVALID,
            RegistryError::AlreadyInstalled => INTERNAL,
        }
    }
}

/// Every known error, by code.
#[derive(Debug, Clone, Default)]
pub struct Registry {
    specs: BTreeMap<Code, &'static ErrorSpec>,
}

impl Registry {
    pub fn from_parts(parts: &[&'static [ErrorSpec]]) -> Result<Registry, RegistryError> {
        let mut specs = BTreeMap::new();
        for part in parts {
            for spec in part.iter() {
                if specs.insert(spec.code, spec).is_some() {
                    return Err(RegistryError::Duplicate(spec.code));
                }
            }
        }
        Ok(Registry { specs })
    }

    /// [`BUILTIN`] alone (its tests prove it has no duplicates). Should a
    /// bad merge ever add one, the first spec for a code wins, so the
    /// registry loses one title rather than every one.
    pub fn builtin() -> Registry {
        Registry::first_wins(BUILTIN)
    }

    /// `specs`, keeping the first spec for each code.
    fn first_wins(specs: &'static [ErrorSpec]) -> Registry {
        let mut map = BTreeMap::new();
        for spec in specs {
            map.entry(spec.code).or_insert(spec);
        }
        Registry { specs: map }
    }

    /// The spec of `code`, or of the code that took its name over while
    /// the old name still resolves (error codes spec 15).
    pub fn get(&self, code: Code) -> Option<&'static ErrorSpec> {
        self.specs
            .get(&code)
            .copied()
            .or_else(|| self.renamed_to(code.as_str()))
    }

    /// Looks a code up by its text (a code that came over the wire). A
    /// renamed name gives the new code's spec until its `alias_until`.
    pub fn by_text(&self, text: &str) -> Option<&'static ErrorSpec> {
        self.specs
            .values()
            .copied()
            .find(|s| s.code.as_str() == text)
            .or_else(|| self.renamed_to(text))
    }

    /// The spec of the code that took the name `old` over, while `old`
    /// still resolves.
    fn renamed_to(&self, old: &str) -> Option<&'static ErrorSpec> {
        let r = renamed(old).filter(|r| r.resolves())?;
        self.specs.get(&r.new).copied()
    }

    /// Every spec, in code order (alphabetical), for docs and `/help`.
    pub fn iter(&self) -> impl Iterator<Item = &'static ErrorSpec> + '_ {
        self.specs.values().copied()
    }

    pub fn len(&self) -> usize {
        self.specs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.specs.is_empty()
    }
}

static GLOBAL: OnceLock<Registry> = OnceLock::new();

/// Installs the server's registry once, at start.
pub fn install(registry: Registry) -> Result<(), RegistryError> {
    GLOBAL
        .set(registry)
        .map_err(|_| RegistryError::AlreadyInstalled)
}

/// The installed registry, or [`BUILTIN`] before [`install`]. Call it
/// where it is used; a reference kept from before [`install`] stays on
/// the fallback.
pub fn global() -> &'static Registry {
    static FALLBACK: OnceLock<Registry> = OnceLock::new();
    GLOBAL
        .get()
        .unwrap_or_else(|| FALLBACK.get_or_init(Registry::builtin))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: ErrorSpec = ErrorSpec {
        code: Code::new("h7/test_base"),
        area: "test",
        title: "",
        message: "",
        next: "",
        fix: "",
        doc: "",
        class: Class::Info,
        severity: Severity::Info,
        fixer: Fixer::Nobody,
        retry: Retry::No,
        show: Show::Message,
        caller_fault: false,
        link: None,
        once: &[],
        fields: &[],
        since: "0.6.0",
        deprecated: None,
        replaces: &[],
    };

    #[test]
    fn a_duplicate_in_the_builtin_list_keeps_the_first_spec() {
        static DUP: &[ErrorSpec] = &[
            ErrorSpec {
                code: Code::new("h7/test_dup"),
                title: "first",
                ..BASE
            },
            ErrorSpec {
                code: Code::new("h7/test_dup"),
                title: "second",
                ..BASE
            },
        ];
        let reg = Registry::first_wins(DUP);
        assert_eq!(reg.len(), 1);
        assert_eq!(
            reg.get(Code::new("h7/test_dup")).map(|s| s.title),
            Some("first")
        );
    }

    #[test]
    fn releases_compare_without_their_pre_release_tag() {
        assert_eq!(triple("0.6.0-dev"), (0, 6, 0));
        assert_eq!(triple("1.2.3+build"), (1, 2, 3));
        let r = Renamed {
            old: "h7/test_old",
            new: Code::new("h7/test_new"),
            since: "0.6.0",
            alias_until: "0.7.0",
        };
        assert!(r.resolves_in("0.6.5"));
        assert!(!r.resolves_in("0.7.0-dev"));
        assert!(!r.resolves_in("0.7.0"));
    }
}
