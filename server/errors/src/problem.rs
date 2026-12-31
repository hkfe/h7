//! The error envelope (error codes spec 9): one problem as every carrier
//! sends it. A plain struct, so `h7-errors` stays free of proto types;
//! `h7-services-api` converts it to and from the wire type.

use crate::registry::fill;
use crate::{Class, ErrorSpec, Fixer, H7Error, RENAMED, Retry, Severity, Show, global};

/// Who a problem comes from when H7 itself raised it (`Problem::from`).
pub const FROM_SERVER: &str = "server";

/// One error or notice, as every carrier sends it (error codes spec 9.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// The code's current name; a renamed old name is read as its new code.
    pub code: String,
    pub message: String,
    pub next: String,
    /// What the fixer must change, filled from the error's fields.
    pub fix: Option<String>,
    pub cause: Option<String>,
    pub class: Class,
    pub severity: Severity,
    pub fixer: Fixer,
    pub retry: Retry,
    pub show: Show,
    pub retry_after_ms: Option<u64>,
    /// `server`, `plugin:<name>`, `backend:<id>` or `client`.
    pub from: String,
    /// The code's details message, encoded.
    pub details: Vec<u8>,
    /// Occurrences folded into this one by its once key.
    pub count: Option<u32>,
    /// The correlation id (contract 8.5).
    pub cause_id: Option<String>,
}

impl Problem {
    /// A problem for `code` with the raise site's text, classified from
    /// the registry (error codes spec 9.4, steps 1 and 4). `fields` fill
    /// the holes of `next` and of the spec's `fix`; an empty `next` takes
    /// the spec's. A renamed old name becomes its new code. A code the
    /// registry does not know is a bug: class `h7`, fixer `h7`, show
    /// `title`.
    pub fn new(
        code: &str,
        message: impl Into<String>,
        next: impl Into<String>,
        fields: &[(&str, &str)],
        from: impl Into<String>,
    ) -> Problem {
        let next = next.into();
        let spec = global().by_text(code);
        let next = match spec {
            Some(s) if next.is_empty() => s.next_with(fields),
            _ => fill(&next, fields),
        };
        let mut problem = Problem {
            code: code.to_string(),
            message: message.into(),
            next,
            fix: None,
            cause: None,
            class: Class::H7,
            severity: Severity::Error,
            fixer: Fixer::H7,
            retry: Retry::No,
            show: Show::Title,
            retry_after_ms: None,
            from: from.into(),
            details: Vec::new(),
            count: None,
            cause_id: None,
        };
        if let Some(s) = spec {
            problem.classify(s, fields);
        }
        problem
    }

    /// Takes the class keys, the current name and the filled `fix` from
    /// `spec`.
    fn classify(&mut self, spec: &ErrorSpec, fields: &[(&str, &str)]) {
        self.code = spec.code.as_str().to_string();
        self.class = spec.class;
        self.severity = spec.severity;
        self.fixer = spec.fixer;
        self.retry = spec.retry;
        self.show = spec.show;
        self.fix = (!spec.fix.is_empty()).then(|| fill(spec.fix, fields));
    }

    /// The same problem with a cause; an empty one is no cause.
    pub fn with_cause(mut self, cause: impl Into<String>) -> Problem {
        let cause = cause.into();
        self.cause = (!cause.is_empty()).then_some(cause);
        self
    }

    /// The same problem with its details message, encoded.
    pub fn with_details(mut self, details: Vec<u8>) -> Problem {
        self.details = details;
        self
    }

    /// The same problem with a wait before the same request may succeed.
    pub fn with_retry_after(mut self, ms: u64) -> Problem {
        self.retry_after_ms = Some(ms);
        self
    }

    /// The name the old `code` fields carry (error codes spec 9.2).
    pub fn legacy_code(&self) -> &str {
        legacy_code(&self.code)
    }

    /// The registry's entry for its code.
    pub fn spec(&self) -> Option<&'static ErrorSpec> {
        global().by_text(&self.code)
    }
}

/// The name a carrier's old `code` field sends for `code` (error codes
/// spec 9.2): a renamed code's old name while the old name still resolves,
/// so an older client that matches it keeps working; any other code as is.
/// Only `h7/` names were ever sent: the second namespace (`h7::gen::io`)
/// never left the server, so its codes go under their new names.
pub fn legacy_code(code: &str) -> &str {
    RENAMED
        .iter()
        .find(|r| r.new.as_str() == code && r.old.starts_with("h7/") && r.resolves())
        .map_or(code, |r| r.old)
}

/// The current name of `code`: the new code for a renamed old name while
/// it resolves, any other code as is.
pub fn current_code(code: &str) -> &str {
    match global().by_text(code) {
        Some(s) => s.code.as_str(),
        None => code,
    }
}

impl H7Error {
    /// The error as the envelope sends it (error codes spec 9.4, steps 1
    /// and 4): class keys from its spec, `fix` filled from its fields,
    /// `from` stamped. The fixer rules and `show` come later (E-8).
    pub fn to_problem(&self, from: impl Into<String>) -> Problem {
        let fields: Vec<(&str, &str)> = self
            .fields()
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let problem = Problem::new(
            self.code().as_str(),
            self.message(),
            self.next_step().unwrap_or_default(),
            &fields,
            from,
        );
        match self.cause_text() {
            Some(cause) => problem.with_cause(cause),
            None => problem,
        }
    }

    /// Its registry entry, if the registry knows its code.
    pub fn spec(&self) -> Option<&'static ErrorSpec> {
        global().get(self.code())
    }
}
