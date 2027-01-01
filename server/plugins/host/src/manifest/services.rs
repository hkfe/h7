//! The services a plugin may declare: the one list.
//!
//! A plugin declares each under `[permissions]` in its `plugin.toml`. A
//! schema-1 plugin can name all but `network` in a `--! permissions:` line:
//! `network` needs the `hosts` list only a schema-2 `plugin.toml` has. The
//! user allows each with `h7-server plugin allow <name> <key>`
//! (`run:<program>`, `network:<host>`). The manifest parser, the plugin
//! runtime and the server all read this table, so they cannot disagree.
//!
//! It is written by hand for now. The 0.5.0 `apis/` generator replaces it
//! with a generated one (plan M1.3).

/// How a plugin declares a service in `[permissions]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// The reason it needs it (text), or `true`.
    Reason,
    /// The programs it runs: `run = { programs = ["git"] }`. The user allows each one
    /// (`run:git`), never `run` alone.
    Programs,
    /// The hosts it reaches: `network = { hosts = ["api.github.com"] }`.
    Hosts,
}

/// One service a plugin may declare.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Service {
    /// Its key in `[permissions]`.
    pub key: &'static str,
    pub form: Form,
    /// A hook service: a plugin holding it loads eagerly.
    pub hook: bool,
}

const fn reason(key: &'static str) -> Service {
    Service {
        key,
        form: Form::Reason,
        hook: false,
    }
}

/// Every service, in the order they are listed to the user.
pub const SERVICES: &[Service] = &[
    reason("model"),
    reason("presence"),
    Service {
        key: "run",
        form: Form::Programs,
        hook: false,
    },
    reason("agents"),
    reason("bypass"),
    reason("sessions"),
    reason("notify"),
    reason("history"),
    reason("manage"),
    Service {
        key: "guard",
        form: Form::Reason,
        hook: true,
    },
    Service {
        key: "network",
        form: Form::Hosts,
        hook: false,
    },
];

/// The service `key` names, if any.
pub fn get(key: &str) -> Option<&'static Service> {
    SERVICES.iter().find(|s| s.key == key)
}

/// Every service's key.
pub fn keys() -> impl Iterator<Item = &'static str> {
    SERVICES.iter().map(|s| s.key)
}

/// Why schema-1 permission `name` (a `--! permissions:` line or a
/// schema-1 `permissions = [...]`) is not taken, if it is not: it names no
/// service, or it is `network`, which needs its hosts.
pub fn schema_1_problem(name: &str) -> Option<String> {
    match get(name) {
        Some(s) if s.form == Form::Hosts => Some(format!(
            "{name} needs a schema-2 plugin.toml: `{name} = {{ hosts = [...] }}` under [permissions]"
        )),
        Some(_) => None,
        None => {
            let known: Vec<&str> = schema_1_keys().collect();
            Some(format!(
                "{name} is not a permission (they are {})",
                known.join(", ")
            ))
        }
    }
}

/// The keys of the services declared with a reason (or `true`).
pub fn with_reason() -> impl Iterator<Item = &'static str> {
    SERVICES
        .iter()
        .filter(|s| s.form == Form::Reason)
        .map(|s| s.key)
}

/// The keys a schema-1 plugin may declare: all but those declared with
/// hosts. `h7-manifest services` prints them for `devtools/scripts/registry.py`.
pub fn schema_1_keys() -> impl Iterator<Item = &'static str> {
    SERVICES
        .iter()
        .filter(|s| s.form != Form::Hosts)
        .map(|s| s.key)
}
