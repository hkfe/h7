//! The error envelope on the wire (error codes spec 9): `h7_errors::Problem`
//! to and from `pb::problems::Problem`, and how a failed call fills
//! `common.ServiceError.problem`. Every carrier keeps its old fields filled
//! through 0.6.x; their `code` holds a renamed code's old name until its
//! alias ends (spec 9.2), and `problem.code` the new one.

use h7_errors::{Class, Fixer, H7Error, Problem, Retry, Severity, Show};
use prost::Message as _;

use crate::pb::problems as p;
use crate::{pb, rt};

pub use h7_errors::{Caller, FROM_SERVER, current_code, legacy_code};

pub fn class_to_wire(c: Class) -> p::ErrorClass {
    match c {
        Class::Input => p::ErrorClass::Input,
        Class::Grant => p::ErrorClass::Grant,
        Class::Config => p::ErrorClass::Config,
        Class::Setup => p::ErrorClass::Setup,
        Class::Network => p::ErrorClass::Network,
        Class::Backend => p::ErrorClass::Backend,
        Class::Plugin => p::ErrorClass::Plugin,
        Class::State => p::ErrorClass::State,
        Class::Limit => p::ErrorClass::Limit,
        Class::Transient => p::ErrorClass::Transient,
        Class::H7 => p::ErrorClass::H7,
        Class::Info => p::ErrorClass::Info,
    }
}

/// None for a value this build does not know.
pub fn class_from_wire(c: i32) -> Option<Class> {
    Some(match p::ErrorClass::try_from(c).ok()? {
        p::ErrorClass::Unspecified => return None,
        p::ErrorClass::Input => Class::Input,
        p::ErrorClass::Grant => Class::Grant,
        p::ErrorClass::Config => Class::Config,
        p::ErrorClass::Setup => Class::Setup,
        p::ErrorClass::Network => Class::Network,
        p::ErrorClass::Backend => Class::Backend,
        p::ErrorClass::Plugin => Class::Plugin,
        p::ErrorClass::State => Class::State,
        p::ErrorClass::Limit => Class::Limit,
        p::ErrorClass::Transient => Class::Transient,
        p::ErrorClass::H7 => Class::H7,
        p::ErrorClass::Info => Class::Info,
    })
}

pub fn severity_to_wire(s: Severity) -> p::Severity {
    match s {
        Severity::Info => p::Severity::Info,
        Severity::Warn => p::Severity::Warn,
        Severity::Error => p::Severity::Error,
        Severity::Fatal => p::Severity::Fatal,
    }
}

pub fn severity_from_wire(s: i32) -> Option<Severity> {
    Some(match p::Severity::try_from(s).ok()? {
        p::Severity::Unspecified => return None,
        p::Severity::Info => Severity::Info,
        p::Severity::Warn => Severity::Warn,
        p::Severity::Error => Severity::Error,
        p::Severity::Fatal => Severity::Fatal,
    })
}

pub fn fixer_to_wire(f: Fixer) -> p::Fixer {
    match f {
        Fixer::Person => p::Fixer::Person,
        Fixer::Author => p::Fixer::Author,
        Fixer::H7 => p::Fixer::H7,
        Fixer::Nobody => p::Fixer::None,
    }
}

pub fn fixer_from_wire(f: i32) -> Option<Fixer> {
    Some(match p::Fixer::try_from(f).ok()? {
        p::Fixer::Unspecified => return None,
        p::Fixer::Person => Fixer::Person,
        p::Fixer::Author => Fixer::Author,
        p::Fixer::H7 => Fixer::H7,
        p::Fixer::None => Fixer::Nobody,
    })
}

pub fn retry_to_wire(r: Retry) -> p::Retry {
    match r {
        Retry::No => p::Retry::No,
        Retry::Yes => p::Retry::Yes,
        Retry::Auto => p::Retry::Auto,
    }
}

pub fn retry_from_wire(r: i32) -> Option<Retry> {
    Some(match p::Retry::try_from(r).ok()? {
        p::Retry::Unspecified => return None,
        p::Retry::No => Retry::No,
        p::Retry::Yes => Retry::Yes,
        p::Retry::Auto => Retry::Auto,
    })
}

pub fn show_to_wire(s: Show) -> p::Show {
    match s {
        Show::Message => p::Show::Message,
        Show::Title => p::Show::Title,
        Show::Log => p::Show::Log,
    }
}

pub fn show_from_wire(s: i32) -> Option<Show> {
    Some(match p::Show::try_from(s).ok()? {
        p::Show::Unspecified => return None,
        p::Show::Message => Show::Message,
        p::Show::Title => Show::Title,
        p::Show::Log => Show::Log,
    })
}

impl From<Problem> for p::Problem {
    fn from(x: Problem) -> p::Problem {
        p::Problem {
            code: x.code,
            message: x.message,
            next: x.next,
            fix: x.fix,
            cause: x.cause,
            class: class_to_wire(x.class) as i32,
            severity: severity_to_wire(x.severity) as i32,
            fixer: fixer_to_wire(x.fixer) as i32,
            retry: retry_to_wire(x.retry) as i32,
            show: show_to_wire(x.show) as i32,
            retry_after_ms: x.retry_after_ms,
            from: x.from,
            details: x.details,
            count: x.count,
            cause_id: x.cause_id,
        }
    }
}

/// A value this build does not know reads as a bug in H7 (class `h7`,
/// fixer `h7`), shown by its title (error codes spec 9.4 and 9.5).
impl From<p::Problem> for Problem {
    fn from(x: p::Problem) -> Problem {
        Problem {
            code: x.code,
            message: x.message,
            next: x.next,
            fix: x.fix,
            cause: x.cause,
            class: class_from_wire(x.class).unwrap_or(Class::H7),
            severity: severity_from_wire(x.severity).unwrap_or(Severity::Error),
            fixer: fixer_from_wire(x.fixer).unwrap_or(Fixer::H7),
            retry: retry_from_wire(x.retry).unwrap_or(Retry::No),
            show: show_from_wire(x.show).unwrap_or(Show::Title),
            retry_after_ms: x.retry_after_ms,
            from: x.from,
            details: x.details,
            count: x.count,
            cause_id: x.cause_id,
        }
    }
}

/// The envelope of a problem H7 raises: `code` with the raise site's
/// text, classified from the registry. A renamed old name becomes its new
/// code.
pub fn wire_problem(code: &str, message: &str, next: &str, from: &str) -> p::Problem {
    Problem::new(code, message, next, &[], from).into()
}

/// The envelope of a notice, as a window may see it: [`wire_problem`]
/// with a cause, when there is one, then the fixer rules with nobody
/// asking and `show` applied (error codes spec 9.4). A carrier fills its
/// old text fields from this envelope's `message`, and sends no notice
/// at all for a `log` code ([`log_only`]).
pub fn notice_problem(
    code: &str,
    message: &str,
    next: &str,
    cause: Option<&str>,
    from: &str,
) -> p::Problem {
    let problem = Problem::new(code, message, next, &[], from);
    match cause {
        Some(cause) => problem.with_cause(cause),
        None => problem,
    }
    .with_caller(Caller::Nobody)
    .shown()
    .into()
}

/// Whether a wire problem is for server.log only (`show = "log"`): it
/// never goes as a notice or an intent (error codes spec 6.6).
pub fn log_only(problem: &p::Problem) -> bool {
    show_from_wire(problem.show) == Some(Show::Log)
}

/// A wire problem as a window may see it: `show` applied (error codes
/// spec 6.6), for a carrier whose problem was built elsewhere (a
/// `notices.raise` with its own envelope). The registry's `show` wins for
/// a code H7 declares; a plugin's own code is left as it is.
pub fn shown(mut problem: p::Problem) -> p::Problem {
    let Some(spec) = h7_errors::global().by_text(&problem.code) else {
        return problem;
    };
    problem.show = show_to_wire(spec.show) as i32;
    if spec.show != Show::Message {
        problem.message = spec.title.to_string();
        problem.cause = None;
    }
    problem
}

/// Whether H7's registry knows `code` (a renamed old name too). A code it
/// does not know (a plugin's own) has no class keys here.
pub fn known(code: &str) -> bool {
    h7_errors::global().by_text(code).is_some()
}

/// A notice's old `level` string for a wire severity (error codes spec
/// 6.3): `fatal` is `error`, and an unknown value is `error` too.
pub fn level_of(severity: i32) -> &'static str {
    match severity_from_wire(severity) {
        Some(Severity::Info) => "info",
        Some(Severity::Warn) => "warn",
        _ => "error",
    }
}

/// The envelope of an `H7Error`, from `from`.
pub fn problem_of_error(e: &H7Error, from: &str) -> p::Problem {
    e.to_problem(from).into()
}

/// The envelope of a failed call H7 answers (error codes spec 9.2). An
/// `h7/busy` error's wait (`gateway.Busy` in `details`) is also its
/// `retry_after_ms`.
pub fn problem_of(e: &rt::ServiceError) -> p::Problem {
    envelope(e).into()
}

/// [`problem_of`] for a window: the fixer rules for `caller` and `show`
/// applied (error codes spec 9.4, steps 2 and 3).
pub fn window_problem(e: &rt::ServiceError, caller: Caller<'_>) -> Problem {
    envelope(e).with_caller(caller).shown()
}

/// The text `show` keeps from a window for this failed call, for
/// server.log; None when a window may see it all.
pub fn withheld(e: &rt::ServiceError) -> Option<String> {
    envelope(e).withheld()
}

/// A failed call as a window gets it (error codes spec 9.2): the
/// envelope of [`window_problem`], and the old fields filled from it, so
/// they never carry text `show` keeps back.
pub fn to_window(e: rt::ServiceError, caller: Caller<'_>) -> pb::common::ServiceError {
    let problem = window_problem(&e, caller);
    pb::common::ServiceError {
        code: legacy_code(&problem.code).to_string(),
        message: problem.message.clone(),
        next: problem.next.clone(),
        cause: problem.cause.clone().unwrap_or_default(),
        details: e.details,
        problem: Some(Box::new(problem.into())),
    }
}

fn envelope(e: &rt::ServiceError) -> Problem {
    let fields: Vec<(&str, &str)> = e
        .fields
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let mut problem = Problem::new(
        &e.code,
        e.message.clone(),
        e.next.clone(),
        &fields,
        FROM_SERVER,
    )
    .with_cause(e.cause.clone())
    .with_details(e.details.clone());
    if e.code == h7_errors::codes::BUSY.as_str()
        && let Ok(busy) = pb::gateway::Busy::decode(e.details.as_slice())
    {
        problem = problem.with_retry_after(busy.retry_after_ms);
    }
    problem
}

/// A failed call as it travels: `problem` set, the old fields filled from
/// it, and `code` the old name of a renamed code (error codes spec 9.2).
pub fn to_wire(e: rt::ServiceError) -> pb::common::ServiceError {
    let problem = problem_of(&e);
    pb::common::ServiceError {
        code: legacy_code(&problem.code).to_string(),
        message: e.message,
        next: problem.next.clone(),
        cause: e.cause,
        details: e.details,
        problem: Some(Box::new(problem)),
    }
}

/// A failed call that came over the wire. Its code is the current name:
/// `problem.code` when the peer sent the envelope, else the old field
/// read through the renames (an older peer).
pub fn from_wire(e: pb::common::ServiceError) -> rt::ServiceError {
    let code = match e.problem {
        Some(p) if !p.code.is_empty() => p.code,
        _ => current_code(&e.code).to_string(),
    };
    rt::ServiceError {
        code,
        message: e.message,
        next: e.next,
        cause: e.cause,
        details: e.details,
        fields: Vec::new(),
    }
}

/// An `H7Error` as a failed call: its code, text and field values.
pub fn service_error(e: &H7Error) -> rt::ServiceError {
    let mut out = rt::ServiceError::new(
        e.code().as_str(),
        e.message(),
        e.next_step().unwrap_or_default(),
    );
    if let Some(cause) = e.cause_text() {
        out = out.with_cause(cause);
    }
    out.fields = e.fields().to_vec();
    out
}

/// A failed call as an `H7Error` with the same code, text and field
/// values. A code the registry does not know is `h7/internal`, with the
/// code in its cause.
pub fn h7_error(e: rt::ServiceError) -> H7Error {
    let spec = h7_errors::global().by_text(&e.code);
    let code = spec.map_or(h7_errors::codes::INTERNAL, |s| s.code);
    let mut out = H7Error::new(code, e.message);
    if !e.next.is_empty() {
        out = out.with_next(e.next);
    }
    let cause = match (spec, e.cause.is_empty()) {
        (Some(_), true) => None,
        (Some(_), false) => Some(e.cause),
        (None, true) => Some(e.code),
        (None, false) => Some(format!("{}: {}", e.code, e.cause)),
    };
    if let Some(cause) = cause {
        out = out.with_cause(cause);
    }
    for (name, value) in e.fields {
        out = out.with_field(name, value);
    }
    out
}
