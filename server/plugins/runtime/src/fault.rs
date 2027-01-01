//! Why a VM entry stopped.

use std::fmt;
use std::time::Duration;

use crate::scrub::redact;

/// Why an entry stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// The plugin raised an error; the VM goes on.
    // h7-lint: allow(plain-error) the text a plugin raised from Luau, not an H7 error
    Error(String),
    /// A task serving another plugin's export call raised an error: the
    /// call fails and the VM goes on. The caller's input may cause it, so
    /// it is logged but not counted against the plugin.
    CallError(String),
    /// A spawned task raised an error and the plugin handled it: it
    /// awaited the task's future or gave it a `Then`. Logged, not counted.
    Handled(String),
    /// The entry ran past its budget; the VM goes on.
    Timeout {
        budget: Duration,
        /// The file whose code ran past it, if Luau code was found.
        file: Option<String>,
    },
    /// The VM ran out of its heap and is dead.
    OutOfMemory,
    /// Host code panicked inside the entry; the VM is dead.
    Panic(String),
    /// The VM is dead or gone: nothing ran.
    Dead,
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Fault::Error(text) | Fault::CallError(text) | Fault::Handled(text) => {
                write!(f, "{text}")
            }
            Fault::Timeout { budget, file } => {
                write!(f, "took longer than {} ms", budget.as_millis())?;
                match file {
                    Some(file) => write!(f, " in {file}"),
                    None => Ok(()),
                }
            }
            Fault::OutOfMemory => write!(f, "ran out of memory"),
            Fault::Panic(text) => write!(f, "H7 failed inside the plugin: {text}"),
            Fault::Dead => write!(f, "the plugin is not running"),
        }
    }
}

impl std::error::Error for Fault {}

impl Fault {
    /// The fault with its text redacted ([`crate::scrub::redact`]): what
    /// a fault book keeps. The host calls it before it takes the books'
    /// lock, as the scrubber runs Luau.
    pub fn redacted(&self) -> Fault {
        self.hidden(redact)
    }

    /// The fault with `hide` run over its text, the stack included. The
    /// host hides vault values with it before [`Fault::redacted`].
    pub fn hidden(&self, hide: impl Fn(&str) -> String) -> Fault {
        match self {
            Fault::Error(text) => Fault::Error(hide(text)),
            Fault::CallError(text) => Fault::CallError(hide(text)),
            Fault::Handled(text) => Fault::Handled(hide(text)),
            Fault::Panic(text) => Fault::Panic(hide(text)),
            other => other.clone(),
        }
    }

    /// Whether the fault counts against the plugin in its fault book:
    /// not a failed export call, not an error the plugin handled, and not
    /// a VM that was already dead.
    pub fn counts(&self) -> bool {
        !matches!(self, Fault::CallError(_) | Fault::Handled(_) | Fault::Dead)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_plugins_own_faults_count() {
        assert!(Fault::Error("x".into()).counts());
        assert!(
            Fault::Timeout {
                budget: Duration::from_millis(5),
                file: None
            }
            .counts()
        );
        assert!(Fault::OutOfMemory.counts());
        assert!(Fault::Panic("p".into()).counts());
        assert!(!Fault::CallError("x".into()).counts());
        assert!(!Fault::Handled("x".into()).counts());
        assert!(!Fault::Dead.counts());
    }

    #[test]
    fn hidden_runs_over_every_text_and_keeps_the_rest() {
        let hide = |t: &str| t.replace("pw", "[secret]");
        assert_eq!(
            Fault::Error("a pw\nstack traceback: pw".into()).hidden(hide),
            Fault::Error("a [secret]\nstack traceback: [secret]".into())
        );
        assert_eq!(
            Fault::CallError("pw".into()).hidden(hide),
            Fault::CallError("[secret]".into())
        );
        assert_eq!(
            Fault::Handled("pw".into()).hidden(hide),
            Fault::Handled("[secret]".into())
        );
        assert_eq!(
            Fault::Panic("pw".into()).hidden(hide),
            Fault::Panic("[secret]".into())
        );
        assert_eq!(Fault::OutOfMemory.hidden(hide), Fault::OutOfMemory);
    }

    #[test]
    fn a_timeout_names_its_budget_and_file() {
        let fault = Fault::Timeout {
            budget: Duration::from_millis(200),
            file: Some("src/a.luau".into()),
        };
        assert_eq!(fault.to_string(), "took longer than 200 ms in src/a.luau");
    }
}
