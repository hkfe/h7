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
    ErrorSpec {
        code: Code::new("h7/bad_argument"),
        title: "A plugin passed a wrong argument",
        next: "check the argument the message names against the API's .d.luau types",
        doc: "A plugin called an H7 API with a missing field, a wrong type or a word not in a union.",
    },
    ErrorSpec {
        code: Code::new("h7/plugin_flood"),
        title: "A plugin asks for too much at once",
        next: "look for a loop that calls without waiting; /plugin log {plugin} shows it",
        doc: "The plugin has more requests waiting than any real load makes, so it is asking in a loop.",
    },
    ErrorSpec {
        code: Code::new("h7/call_failed"),
        title: "Another plugin's exported function failed",
        next: "/plugin log {plugin} shows why",
        doc: "A call to another plugin's export raised an error or ran past its budget.",
    },
    ErrorSpec {
        code: Code::new("h7/cancelled"),
        title: "The plugin gave up on a call",
        next: "nothing to do",
        doc: "The plugin cancelled a Future before its answer came (Future:Cancel()).",
    },
    ErrorSpec {
        code: Code::new("h7/dep_missing"),
        title: "A plugin needs another plugin that is not there",
        next: "install the dependency, or add it under [dependencies]",
        doc: "A dependency is not installed, not loaded, or exports nothing.",
    },
    ErrorSpec {
        code: Code::new("h7/export_cycle"),
        title: "Calls between plugins nest too deep",
        next: "look for two plugins that call each other while answering",
        doc: "Exported calls between plugins nest past the depth limit, which a cycle of awaits does.",
    },
    ErrorSpec {
        code: Code::new("h7/lazy_lasting"),
        title: "A lazy plugin made a lasting call while it loaded",
        next: "make the plugin eager, or move the call out of load",
        doc: "A lazy plugin may only make calls that end while it loads; subscriptions and streams wait.",
    },
    ErrorSpec {
        code: Code::new("h7/not_async"),
        title: "A plugin waited outside a task",
        next: "wrap the code in Tasks:Spawn",
        doc: "Waiting (Signal:Wait(), Future:Await()) only works inside a task, not in plain code.",
    },
    ErrorSpec {
        code: Code::new("h7/service_undeclared"),
        title: "A plugin used a service it did not declare",
        next: "add it under [services] in plugin.toml",
        doc: "h7:GetService names a service the plugin's manifest does not list.",
    },
    ErrorSpec {
        code: Code::new("h7/unavailable"),
        title: "The service exists but this build has no host for it",
        next: "update H7, or use another service",
        doc: "The schema declares the service, but this H7 build does not serve it yet.",
    },
    ErrorSpec {
        code: Code::new("h7/stream_overrun"),
        title: "A plugin did not keep up with a stream",
        next: "read the stream with Next in a loop while it is open",
        doc: "A stream held 256 unread items, so H7 closed it rather than drop one; Next then \
              returns the h7/stream_overrun error after the queued items.",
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
