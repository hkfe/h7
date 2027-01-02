//! Refusals are loud once (design rule P8, contract spec 8.1, error codes
//! spec 11.2). When the Warden refuses a call a plugin sent, it is the
//! problem `h7/plugin_refused`, whose once key is the plugin, the tool and
//! the plugin's version. The plugin's log gets it once, with the fix to
//! make ([`refusal_fix`]), and the audit sink after this one (server.log)
//! sees only that first refusal in full. Repeats are counted in the
//! plugin's book ([`FaultBook::refusals`]) until the next revive, and
//! server.log gets one summary line per key every 5 minutes while the
//! count grows. The plugin's actor writes the rows to its node and raises
//! `h7/plugin_refused` once per row.
//!
//! [`FaultBook::refusals`]: h7_plugins_runtime::faults::FaultBook::refusals

use std::sync::Arc;

use h7_errors::codes;
use h7_errors::once::Seen;
use h7_kernel::Address;
use h7_warden::{AuditEntry, AuditSink, Decision};

use h7_services_api::{registry, rt};

use crate::books::Books;
use crate::catalog::scope_of_tool;

/// The Warden's audit sink on a node that runs plugins: a plugin's
/// refusals go to its log once, then to `inner` once.
pub struct PluginAudit {
    inner: Arc<dyn AuditSink>,
    books: Books,
}

impl PluginAudit {
    pub fn new(inner: Arc<dyn AuditSink>, books: Books) -> PluginAudit {
        PluginAudit { inner, books }
    }
}

impl AuditSink for PluginAudit {
    fn record(&self, e: AuditEntry) {
        let Decision::Refused { code } = e.decision else {
            return self.inner.record(e);
        };
        let Some(plugin) = plugin_of(&e.from) else {
            return self.inner.record(e);
        };
        // `tool:git:read` is the Warden's label for the tool `git:read`.
        let tool = e.action.strip_prefix("tool:").unwrap_or(&e.action);
        let fix = refusal_fix(tool, code);
        let now = e.time_ms;
        // Counted by tool for the daily plugin report (plugin API v3 17.6).
        self.books.reports().refused(&plugin, tool);
        match self
            .books
            .with(&plugin, |b| b.refused(tool, code, &fix, now))
        {
            Seen::First => self.inner.record(e),
            Seen::Summary(count) => tracing::warn!(
                target: "h7::audit",
                code,
                plugin = %plugin,
                tool,
                count,
                "refused again: {count} times since the last revive"
            ),
            Seen::Counted => {}
        }
    }
}

/// The plugin a sender's address names: `git` in
/// `h7://you/laptop/plugin/git`.
fn plugin_of(from: &str) -> Option<String> {
    let addr: Address = from.parse().ok()?;
    let (kind, id) = addr.pairs().next()?;
    (kind == "plugin").then(|| id.to_string())
}

/// What the plugin's author changes so the Warden lets `tool` through,
/// for a refusal with `code`: the scope the grant lacks, read from the
/// schema's grants (`registry::GRANTS`), or else the `fix` the spec
/// gives (error codes spec 11.2). A tool the schema does not know is
/// still named, so the fix never points back at the log line itself.
pub fn refusal_fix(tool: &str, code: &str) -> String {
    if codes::TOOL_NOT_GRANTED != code {
        return spec_fix(code);
    }
    scope_fix(tool).unwrap_or_else(|| {
        format!("declare the service that needs {tool} in [services] in plugin.toml")
    })
}

/// The fix the spec gives for a refusal with `code`: the code's own `fix`
/// or `next`, else `h7/plugin_refused`'s `fix`.
fn spec_fix(code: &str) -> String {
    let registry = h7_errors::global();
    let own = (registry.by_text(code))
        .map(|s| if s.fix.is_empty() { s.next } else { s.fix })
        .filter(|fix| !fix.is_empty());
    own.or_else(|| registry.get(codes::PLUGIN_REFUSED).map(|s| s.fix))
        .unwrap_or_default()
        .to_string()
}

/// What to add to plugin.toml so the grant holds `tool`, from the
/// schema's grants. None for a tool of a service the schema does not
/// know.
fn scope_fix(tool: &str) -> Option<String> {
    let (key, rest) = tool.split_once(':')?;
    let scope = scope_of_tool(tool);
    // A scope no plugin may hold, or a tool that is no scope (`logs:read`,
    // `server:stop`): the schema keeps both from every plugin grant.
    let called = (registry::METHODS.iter()).any(|m| m.requires.tool == tool);
    if scope.is_some_and(|s| !s.grantable) || (scope.is_none() && called) {
        return Some(format!("no plugin is granted {tool}; use another way"));
    }
    let service = registry::grant(key)?;
    let param = |kind: rt::ParamKind| service.params.iter().any(|p| p.kind == kind);
    Some(if scope.is_some_and(|s| !s.basic) {
        format!("declare scopes = [\"{rest}\"] for {key} in [services] in plugin.toml")
    } else if scope.is_none() && param(rt::ParamKind::Programs) {
        format!("list \"{rest}\" in programs for {key} in [services] in plugin.toml")
    } else if scope.is_none() && param(rt::ParamKind::Hosts) {
        format!("list \"{rest}\" in hosts for {key} in [services] in plugin.toml")
    } else {
        format!("declare {key} in [services] in plugin.toml")
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::Mutex;

    use h7_warden::GrantSeen;

    use super::*;

    const TOOL_NOT_GRANTED: &str = "h7/tool_not_granted";

    #[derive(Default)]
    struct Heard(Mutex<Vec<AuditEntry>>);

    impl AuditSink for Heard {
        fn record(&self, e: AuditEntry) {
            self.0.lock().unwrap().push(e);
        }
    }

    fn entry(from: &str, action: &str, decision: Decision) -> AuditEntry {
        AuditEntry {
            time_ms: 0,
            msg_id: [0; 16],
            kind: "call",
            from: from.into(),
            to: "h7://you/laptop/svc/git".into(),
            grant: GrantSeen::Token,
            issuer: None,
            action: action.into(),
            decision,
            taint: Default::default(),
            isolation: None,
        }
    }

    const GIT: &str = "h7://you/laptop/plugin/git";
    const REFUSED: Decision = Decision::Refused {
        code: TOOL_NOT_GRANTED,
    };

    #[test]
    fn a_refusal_is_logged_once_with_its_fix_and_passed_on_once() {
        let seen = Arc::new(Heard::default());
        let books = Books::default();
        let audit = PluginAudit::new(seen.clone(), books.clone());
        for _ in 0..5 {
            audit.record(entry(GIT, "tool:git:read", REFUSED));
        }
        let lines: Vec<String> = books.log("git").into_iter().map(|l| l.text).collect();
        assert_eq!(
            lines,
            [
                "h7/plugin_refused git was refused git:read (x5)",
                "  fix:    declare git in [services] in plugin.toml",
                "  next:   update the plugin, or tell its author: /plugin log shows the fix",
            ],
            "one line and its details, with the count"
        );
        assert_eq!(seen.0.lock().unwrap().len(), 1, "server.log has it once");
        let (kept, over) = books.with("git", |b| b.refusals());
        let rows: Vec<_> = (kept.iter())
            .map(|r| (r.tool.as_str(), r.code.as_str(), r.count))
            .collect();
        assert_eq!(
            rows,
            [("git:read", TOOL_NOT_GRANTED, 5)],
            "the repeats are counted"
        );
        assert_eq!(over, 0);
    }

    #[test]
    fn three_hundred_refusals_are_one_full_line_and_one_notice() {
        let seen = Arc::new(Heard::default());
        let books = Books::default();
        let audit = PluginAudit::new(seen.clone(), books.clone());
        for _ in 0..300 {
            audit.record(entry(GIT, "tool:git:write", REFUSED));
        }
        assert_eq!(seen.0.lock().unwrap().len(), 1, "server.log has it once");
        let lines = books.log("git");
        assert_eq!(lines.len(), 3, "one problem in the log");
        assert_eq!(
            lines[0].text,
            "h7/plugin_refused git was refused git:write (x300)"
        );
        let due = books.with("git", |b| b.take_refusals()).unwrap();
        assert_eq!(due.notice.len(), 1);
        let r = &due.rows[0];
        assert_eq!((r.tool.as_str(), r.count), ("git:write", 300));
        assert!(r.once.starts_with("once-"), "the notice id is the key's");
        assert_eq!(
            r.fix, "declare scopes = [\"write\"] for git in [services] in plugin.toml",
            "the hint names the scope to add"
        );
    }

    #[test]
    fn another_tool_is_logged_too_and_a_revive_logs_it_again() {
        let seen = Arc::new(Heard::default());
        let books = Books::default();
        let audit = PluginAudit::new(seen.clone(), books.clone());
        audit.record(entry(GIT, "tool:git:read", REFUSED));
        audit.record(entry(GIT, "tool:git:write", REFUSED));
        audit.record(entry(GIT, "tool:git:read", REFUSED));
        assert_eq!(seen.0.lock().unwrap().len(), 2);
        books.revived("git");
        audit.record(entry(GIT, "tool:git:read", REFUSED));
        assert_eq!(seen.0.lock().unwrap().len(), 3);
        let refused = (books.log("git").into_iter())
            .filter(|l| {
                l.text
                    .starts_with("h7/plugin_refused git was refused git:read")
            })
            .count();
        assert_eq!(refused, 2);
    }

    #[test]
    fn a_new_plugin_version_logs_it_again() {
        let seen = Arc::new(Heard::default());
        let books = Books::default();
        let audit = PluginAudit::new(seen.clone(), books.clone());
        books.with("git", |b| b.refusals_of("1.0.0"));
        audit.record(entry(GIT, "tool:git:read", REFUSED));
        audit.record(entry(GIT, "tool:git:read", REFUSED));
        let old = books.with("git", |b| b.refusals().0[0].once.clone());
        books.with("git", |b| b.refusals_of("1.1.0"));
        audit.record(entry(GIT, "tool:git:read", REFUSED));
        assert_eq!(seen.0.lock().unwrap().len(), 2, "server.log has each once");
        let rows = books.with("git", |b| b.refusals().0);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].count, 1);
        assert_ne!(rows[0].once, old, "the version is in the key");
    }

    #[test]
    fn admissions_and_refusals_of_others_pass_through_untouched() {
        let seen = Arc::new(Heard::default());
        let books = Books::default();
        let audit = PluginAudit::new(seen.clone(), books.clone());
        let tui = "h7://you/laptop/client/tui";
        for _ in 0..3 {
            audit.record(entry(tui, "tool:git:read", REFUSED));
            audit.record(entry(GIT, "tool:git:read", Decision::Admitted));
        }
        assert_eq!(seen.0.lock().unwrap().len(), 6);
        assert!(books.log("git").is_empty());
    }

    #[test]
    fn the_fix_names_what_to_change_in_plugin_toml() {
        assert_eq!(
            refusal_fix("exec:git", TOOL_NOT_GRANTED),
            "list \"git\" in programs for exec in [services] in plugin.toml"
        );
        assert_eq!(
            refusal_fix("net:api.example.com", TOOL_NOT_GRANTED),
            "list \"api.example.com\" in hosts for net in [services] in plugin.toml"
        );
        assert_eq!(
            refusal_fix("logs:read", TOOL_NOT_GRANTED),
            "no plugin is granted logs:read; use another way"
        );
        assert_eq!(
            refusal_fix("plugins:manage", TOOL_NOT_GRANTED),
            "no plugin is granted plugins:manage; use another way"
        );
        assert_eq!(
            refusal_fix("git:write", TOOL_NOT_GRANTED),
            "declare scopes = [\"write\"] for git in [services] in plugin.toml"
        );
        assert_eq!(
            refusal_fix("h7:unknown", TOOL_NOT_GRANTED),
            "declare the service that needs h7:unknown in [services] in plugin.toml",
            "an unknown service: the fix still names the tool"
        );
        assert_eq!(
            refusal_fix("nocolon", TOOL_NOT_GRANTED),
            "declare the service that needs nocolon in [services] in plugin.toml"
        );
        assert_eq!(
            refusal_fix("git:read", "h7/read_only"),
            "ask for a grant without read-only"
        );
    }
}
