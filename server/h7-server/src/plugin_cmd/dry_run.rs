//! `h7-server plugin dry-run [dir] [--json]` (plugin API v3 16.6): runs a
//! plugin dry on a fake H7 and prints the trace.
//!
//! The plugin starts, then a scratch thread is made in a folder it may
//! read and runs one turn. A read (see `h7_plugins_host::dry::is_read`)
//! goes through and gets an empty success. Every other call is held
//! back: the plugin gets an empty success, and the trace lists the call.
//! The trace is evidence of what the plugin tries, not proof of what it
//! will do.

use std::path::Path;

use crate::plugin_test::{DryTrace, dry_run};
use crate::term::Term;

use super::PluginCmdError;

/// Runs the plugin at `dir` dry.
pub fn trace(dir: &Path) -> Result<DryTrace, PluginCmdError> {
    dry_run(dir).map_err(PluginCmdError::Tests)
}

/// The trace as JSON: `effects` as `{ method, args, at_ms }`, in order.
pub fn to_json(t: &DryTrace) -> serde_json::Value {
    let effects: Vec<serde_json::Value> = (t.effects.iter())
        .map(|e| {
            serde_json::json!({
                "method": e.method,
                "args": e.args_summary,
                "at_ms": e.at_ms,
            })
        })
        .collect();
    serde_json::json!({
        "name": t.name,
        "thread": t.thread,
        "status": t.status,
        "effects": effects,
        "reads": t.reads,
        "refused": t.refused,
        "faults": t.faults,
    })
}

/// The trace as text: a line per held call, in order, then the reads,
/// the refusals and the faults.
pub fn render(t: &DryTrace, term: &Term) -> String {
    let mut out = String::new();
    let n = t.effects.len();
    let said = format!(
        "{n} call{} held back on {}",
        if n == 1 { "" } else { "s" },
        t.thread
    );
    let plain = format!("{} ({}): {said}", t.name, t.status);
    out.push_str(&term.ok(&plain, &format!("Dry run of {}", t.name), &said));
    out.push('\n');
    for (i, e) in t.effects.iter().enumerate() {
        let line = format!("{}. {} {}", i + 1, e.method, e.args_summary);
        out.push_str(&term.detail(&format!("  {line}"), &line));
        out.push('\n');
    }
    if !t.reads.is_empty() {
        let line = format!("read: {}", t.reads.join(", "));
        out.push_str(&term.detail(&format!("  {line}"), &line));
        out.push('\n');
    }
    for r in &t.refused {
        let line = format!("refused: {r}");
        out.push_str(&term.detail(&format!("  {line}"), &line));
        out.push('\n');
    }
    for f in &t.faults {
        let line = format!("fault: {f}");
        out.push_str(&term.detail(&format!("  {line}"), &line));
        out.push('\n');
    }
    let note = "nothing was changed: this shows what the plugin tries, not what it will do";
    out.push_str(&term.detail(note, note));
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use h7_plugins_host::dry::DryEffect;

    use super::*;

    fn trace() -> DryTrace {
        DryTrace {
            name: "p".into(),
            thread: "thread/dry-run".into(),
            effects: vec![
                DryEffect {
                    method: "files.write".into(),
                    args_summary: "{\"path\":\"a\"}".into(),
                    at_ms: 1,
                },
                DryEffect {
                    method: "files.remove".into(),
                    args_summary: "{\"path\":\"b\"}".into(),
                    at_ms: 2,
                },
            ],
            reads: vec!["files.exists".into()],
            refused: Vec::new(),
            faults: vec!["turn_ended: boom".into()],
            status: "running".into(),
        }
    }

    #[test]
    fn the_text_lists_every_held_call_in_order() {
        let text = render(&trace(), &Term::PLAIN);
        let write = text.find("1. files.write").unwrap_or(usize::MAX);
        let remove = text.find("2. files.remove").unwrap_or(0);
        assert!(write < remove, "{text}");
        assert!(
            text.contains("2 calls held back on thread/dry-run"),
            "{text}"
        );
        assert!(text.contains("read: files.exists"), "{text}");
        assert!(text.contains("fault: turn_ended: boom"), "{text}");
    }

    #[test]
    fn the_json_keeps_the_order() {
        let j = to_json(&trace());
        assert_eq!(j["effects"][0]["method"], "files.write");
        assert_eq!(j["effects"][1]["method"], "files.remove");
        assert_eq!(j["reads"][0], "files.exists");
        assert_eq!(j["faults"][0], "turn_ended: boom");
    }
}
