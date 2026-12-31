//! Refusals are loud once (design rule P8, contract spec 8.1). When the
//! Warden refuses a call a plugin sent, the plugin's log gets one line per
//! tool and code, with the fix to make ([`fix_for`]), and the audit sink
//! after this one (server.log) sees only that first refusal in full.
//! Repeats are counted in the plugin's book ([`FaultBook::refusals`])
//! until the next revive, and server.log gets one summary line per pair
//! every 5 minutes while the count grows. The plugin's actor writes the
//! rows to its node and raises `h7/plugin_refused` once per row.
//!
//! [`FaultBook::refusals`]: h7_plugins_runtime::faults::FaultBook::refusals

use std::sync::Arc;

use h7_errors::codes;
use h7_kernel::Address;
use h7_plugins_runtime::faults::Refused;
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
        let fix = fix_for(tool, code);
        let now = e.time_ms;
        match self
            .books
            .with(&plugin, |b| b.refused(tool, code, &fix, now))
        {
            Refused::First => self.inner.record(e),
            Refused::Summary(count) => tracing::warn!(
                target: "h7::audit",
                code,
                plugin = %plugin,
                tool,
                count,
                "refused again: {count} times since the last revive"
            ),
            Refused::Counted => {}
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
/// for a refusal with `code`. A refusal that is not about the grant's
/// tools gives the code's own next step.
pub fn fix_for(tool: &str, code: &str) -> String {
    // The Warden's refusal of a tool the grant lacks.
    if codes::TOOL_NOT_GRANTED != code {
        return (h7_errors::global().by_text(code))
            .map(|s| s.next.to_string())
            .filter(|next| !next.is_empty())
            .unwrap_or_else(|| "check [services] in plugin.toml".to_string());
    }
    let Some((key, rest)) = tool.split_once(':') else {
        return format!("declare the service that needs {tool} in [services] in plugin.toml");
    };
    let scope = scope_of_tool(tool);
    // A scope no plugin may hold, or a tool that is no scope (`logs:read`,
    // `server:stop`): the schema keeps both from every plugin grant.
    let called = (registry::METHODS.iter()).any(|m| m.requires.tool == tool);
    if scope.is_some_and(|s| !s.grantable) || (scope.is_none() && called) {
        return format!("no plugin is granted {tool}; use another way");
    }
    let service = registry::grant(key);
    let param =
        |kind: rt::ParamKind| service.is_some_and(|g| g.params.iter().any(|p| p.kind == kind));
    if scope.is_some_and(|s| !s.basic) {
        format!("declare scopes = [\"{rest}\"] for {key} in [services] in plugin.toml")
    } else if scope.is_none() && param(rt::ParamKind::Programs) {
        format!("list \"{rest}\" in programs for {key} in [services] in plugin.toml")
    } else if scope.is_none() && param(rt::ParamKind::Hosts) {
        format!("list \"{rest}\" in hosts for {key} in [services] in plugin.toml")
    } else if service.is_some() {
        format!("declare {key} in [services] in plugin.toml")
    } else {
        format!("declare the service that needs {tool} in [services] in plugin.toml")
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::Mutex;

    use h7_warden::GrantSeen;

    use super::*;

    const TOOL_NOT_GRANTED: &str = "h7/tool_not_granted";

    #[derive(Default)]
    struct Seen(Mutex<Vec<AuditEntry>>);

    impl AuditSink for Seen {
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
        let seen = Arc::new(Seen::default());
        let books = Books::default();
        let audit = PluginAudit::new(seen.clone(), books.clone());
        for _ in 0..5 {
            audit.record(entry(GIT, "tool:git:read", REFUSED));
        }
        let lines: Vec<String> = books.log("git").into_iter().map(|l| l.text).collect();
        assert_eq!(
            lines,
            ["refused git:read (h7/tool_not_granted): declare git in [services] in plugin.toml"]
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
        let seen = Arc::new(Seen::default());
        let books = Books::default();
        let audit = PluginAudit::new(seen.clone(), books.clone());
        for _ in 0..300 {
            audit.record(entry(GIT, "tool:git:write", REFUSED));
        }
        assert_eq!(seen.0.lock().unwrap().len(), 1, "server.log has it once");
        let due = books.with("git", |b| b.take_refusals()).unwrap();
        assert_eq!(due.notice.len(), 1);
        let r = &due.rows[0];
        assert_eq!((r.tool.as_str(), r.count), ("git:write", 300));
        assert_eq!(
            r.fix, "declare scopes = [\"write\"] for git in [services] in plugin.toml",
            "the hint names the scope to add"
        );
    }

    #[test]
    fn another_tool_is_logged_too_and_a_revive_logs_it_again() {
        let seen = Arc::new(Seen::default());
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
            .filter(|l| l.text.starts_with("refused git:read"))
            .count();
        assert_eq!(refused, 2);
    }

    #[test]
    fn admissions_and_refusals_of_others_pass_through_untouched() {
        let seen = Arc::new(Seen::default());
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
            fix_for("exec:git", TOOL_NOT_GRANTED),
            "list \"git\" in programs for exec in [services] in plugin.toml"
        );
        assert_eq!(
            fix_for("net:api.example.com", TOOL_NOT_GRANTED),
            "list \"api.example.com\" in hosts for net in [services] in plugin.toml"
        );
        assert_eq!(
            fix_for("logs:read", TOOL_NOT_GRANTED),
            "no plugin is granted logs:read; use another way"
        );
        assert_eq!(
            fix_for("plugins:manage", TOOL_NOT_GRANTED),
            "no plugin is granted plugins:manage; use another way"
        );
        assert_eq!(
            fix_for("git:write", TOOL_NOT_GRANTED),
            "declare scopes = [\"write\"] for git in [services] in plugin.toml"
        );
        assert_eq!(
            fix_for("h7:unknown", TOOL_NOT_GRANTED),
            "declare the service that needs h7:unknown in [services] in plugin.toml"
        );
        assert_eq!(
            fix_for("git:read", "h7/read_only"),
            "ask for a grant without read-only"
        );
    }
}
