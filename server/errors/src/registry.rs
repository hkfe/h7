//! The error registry: every code H7 can show, with its title, default
//! next step and docs. The schema declares errors (spec 9.1, 10.2); the
//! generator (Plan 5) emits one `&'static [ErrorSpec]` per schema, and the
//! server installs `BUILTIN` plus those parts at start.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use crate::{Code, Coded, H7Error};

/// One declared error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ErrorSpec {
    pub code: Code,
    /// Short title for docs and help.
    pub title: &'static str,
    /// The default next step; `{hole}`s are filled by [`ErrorSpec::next_with`].
    pub next: &'static str,
    /// Longer explanation for the docs.
    pub doc: &'static str,
}

impl ErrorSpec {
    /// `next` with each `{key}` replaced by its value, in one pass: a
    /// value is never filled again, and a hole with no value stays as
    /// written.
    pub fn next_with(&self, args: &[(&str, &str)]) -> String {
        let mut out = String::with_capacity(self.next.len());
        let mut rest = self.next;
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

    /// An error with this code and its filled next step.
    pub fn error(&self, message: impl Into<String>, args: &[(&str, &str)]) -> H7Error {
        let error = H7Error::new(self.code, message);
        if self.next.is_empty() {
            error
        } else {
            error.with_next(self.next_with(args))
        }
    }
}

pub const REGISTRY_INVALID: Code = Code::new("h7/registry_invalid");

/// `h7/internal`: a state H7 should never reach.
const INTERNAL: Code = Code::new("h7/internal");

/// H7's own base errors, until the generator emits the schema's list.
pub const BUILTIN: &[ErrorSpec] = &[
    ErrorSpec {
        code: INTERNAL,
        title: "Something inside H7 failed",
        next: "it was logged; h7 bug --with-log reports it",
        doc: "A state H7 should never reach. It is a bug in H7, not in your setup.",
    },
    // The service runtime's codes (h7_services_gen::ir::BUILTIN_ERRORS):
    // every service call can end in one, so no schema declares them.
    ErrorSpec {
        code: Code::new("h7/bad_argument"),
        title: "a Luau argument has the wrong type",
        next: "check the argument against the service's .d.luau types",
        doc: "A plugin passed a Luau value that does not match the call's typed arguments.",
    },
    ErrorSpec {
        code: Code::new("h7/bad_request"),
        title: "the call's arguments do not decode",
        next: "check the call's arguments against the service docs",
        doc: "The bytes of a call are not the request message its method declares.",
    },
    ErrorSpec {
        code: Code::new("h7/busy"),
        title: "the actor is busy",
        next: "it retries by itself after the wait it was given",
        doc: "The service's queue is full; the reply says how long to wait before retrying.",
    },
    ErrorSpec {
        code: Code::new("h7/denied"),
        title: "the grant does not allow this call",
        next: "ask for a grant with the facts the docs list for it",
        doc: "The caller's grant lacks a fact the method requires (spec 8).",
    },
    ErrorSpec {
        code: Code::new("h7/unknown_method"),
        title: "the service has no such method",
        next: "update the client, or check the method name",
        doc: "The call names a method or remote the service does not declare, often a client \
              newer or older than the server.",
    },
    ErrorSpec {
        code: Code::new("h7/config_invalid"),
        title: "config.toml has a setting H7 cannot use",
        next: "fix the setting shown, or remove it to use the default",
        doc: "A value in config.toml or an H7_LIMITS_ / H7_ISOLATION_ variable is missing its \
              table, has the wrong type, is out of range, is a malformed limits.rate entry, or \
              names an isolation level this build cannot enforce.",
    },
    ErrorSpec {
        code: Code::new("h7/isolation_looser"),
        title: "A child asked for looser isolation than its parent",
        next: "start the child at its parent's level or stricter",
        doc: "A child thread is never looser than its parent's grant (spec 8).",
    },
    ErrorSpec {
        code: Code::new("h7/isolation_above_max"),
        title: "Isolation stricter than isolation.max",
        next: "ask for a looser level, or raise isolation.max in config.toml",
        doc: "isolation.max is the strictest level this node allows.",
    },
    ErrorSpec {
        code: Code::new("h7/isolation_unavailable"),
        title: "This isolation level is not built yet",
        next: "use I0, I1 or I2 (I2 runs as I1 until worktrees ship)",
        doc: "0.6.0 enforces I0 and I1; I2 falls back to I1; I3 and I4 are refused rather than \
              run weaker.",
    },
    ErrorSpec {
        code: Code::new("h7/plugin_error"),
        title: "A plugin stopped",
        next: "it restarts in 30 s, or /plugin reload {name} · /plugin log {name}",
        doc: "A plugin raised an error or crashed. It restarts after 30 s, 2 min, then 10 min, \
              then stays parked until reloaded.",
    },
    ErrorSpec {
        code: Code::new("h7/trace_setup"),
        title: "Tracing could not start",
        next: "check H7_TRACE, H7_LOG and OTEL_EXPORTER_OTLP_ENDPOINT",
        doc: "server.log could not be opened, the log filter is not valid, or an exporter \
              named in H7_TRACE could not start.",
    },
    ErrorSpec {
        code: REGISTRY_INVALID,
        title: "Two errors share a code",
        next: "rename one in the schema and regenerate",
        doc: "Every error code is declared once across H7 and its schemas.",
    },
    // The backend runtime's codes (h7_backend_runtime::codes, Plan 6B).
    ErrorSpec {
        code: Code::new("h7/backend_spawn_failed"),
        title: "A backend could not be started",
        next: "check that the CLI is installed and on the thread's PATH, and that its secrets \
               are in the vault",
        doc: "H7 could not find or start the backend's program, or a secret it needs is missing.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_exited"),
        title: "A backend stopped on its own",
        next: "read the cause; send a message to start it again",
        doc: "The backend's process ended without H7 stopping it. The last line it wrote to \
              stderr is the cause.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_rpc_error"),
        title: "A backend did not answer a request",
        next: "update the CLI; if it goes on, h7 bug --with-log reports it",
        doc: "A request H7 sent was answered with an error, or never answered before the \
              process ended.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_stalled"),
        title: "A backend is slow to answer",
        next: "wait, or interrupt the turn; a stuck CLI is stopped when the thread cools",
        doc: "A request H7 sent has had no answer for the stall limit (60 s by default), or an \
              API stream stopped sending in the middle of a reply.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_input_refused"),
        title: "The backend cannot take that input",
        next: "read the cause: the backend may not support it, or the request it answers is gone",
        doc: "An input the backend session refused: an unknown mode, an unsupported change, an \
              answer to no open request, or a session that has ended.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_record_failed"),
        title: "H7 could not record a backend's events",
        next: "check the disk H7's home is on; h7 doctor checks the store",
        doc: "Appending to or flushing a thread's log failed, or stayed busy past the limit.",
    },
];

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

    pub fn get(&self, code: Code) -> Option<&'static ErrorSpec> {
        self.specs.get(&code).copied()
    }

    /// Looks a code up by its text (a code that came over the wire).
    pub fn by_text(&self, text: &str) -> Option<&'static ErrorSpec> {
        self.specs
            .values()
            .copied()
            .find(|s| s.code.as_str() == text)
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

    #[test]
    fn a_duplicate_in_the_builtin_list_keeps_the_first_spec() {
        static DUP: &[ErrorSpec] = &[
            ErrorSpec {
                code: Code::new("h7/test_dup"),
                title: "first",
                next: "",
                doc: "",
            },
            ErrorSpec {
                code: Code::new("h7/test_dup"),
                title: "second",
                next: "",
                doc: "",
            },
        ];
        let reg = Registry::first_wins(DUP);
        assert_eq!(reg.len(), 1);
        assert_eq!(
            reg.get(Code::new("h7/test_dup")).map(|s| s.title),
            Some("first")
        );
    }
}
