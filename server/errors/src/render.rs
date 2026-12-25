//! The one rendered form of an error, and a miette handler that uses it.

use std::fmt;

use miette::{Diagnostic, ReportHandler};

use crate::error::chain;

const CAUSE: &str = "  cause:  ";
const NEXT: &str = "  next:   ";

/// Renders an error (spec 10.2):
///
/// ```text
/// manager stopped: h7/plugin_error
///   cause:  src/profile.luau:38 floor() got nil (Costs.Calls missing)
///   next:   it restarts in 30 s, or /plugin reload manager · /plugin log manager
/// ```
///
/// Blank parts are left out; further lines of a part line up under its
/// first.
pub fn render_parts(head: &str, cause: Option<&str>, next: Option<&str>) -> String {
    let mut out = head.to_string();
    for (label, text) in [(CAUSE, cause), (NEXT, next)] {
        let Some(text) = text.filter(|t| !t.trim().is_empty()) else {
            continue;
        };
        for (i, line) in text.lines().enumerate() {
            out.push('\n');
            if i == 0 {
                out.push_str(label);
            } else {
                out.push_str(&" ".repeat(label.len()));
            }
            out.push_str(line);
        }
    }
    out
}

/// Any diagnostic in the H7 form: its message (plus `: <code>` unless the
/// message already ends with it), its source chain, its help.
pub fn render_diagnostic(error: &dyn Diagnostic) -> String {
    let mut head = error.to_string();
    if let Some(code) = error.code() {
        let code = code.to_string();
        if !head.ends_with(&code) {
            head.push_str(": ");
            head.push_str(&code);
        }
    }
    let cause = error.source().map(chain);
    let next = error.help().map(|h| h.to_string());
    render_parts(&head, cause.as_deref(), next.as_deref())
}

/// A miette report handler that prints every diagnostic in the H7 form.
#[derive(Debug, Default, Clone, Copy)]
pub struct H7Handler;

impl ReportHandler for H7Handler {
    fn debug(&self, error: &dyn Diagnostic, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&render_diagnostic(error))
    }
}

/// Makes [`H7Handler`] miette's report handler for this process. Call once
/// at start; a second call fails.
pub fn install_hook() -> Result<(), miette::InstallError> {
    miette::set_hook(Box::new(|_| Box::new(H7Handler)))
}
