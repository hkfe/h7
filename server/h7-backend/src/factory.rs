//! How the drivers are built. h7-core runs sessions on any [`Backend`] and
//! knows no driver crate (check-deps R10): the server, which links them
//! all, hands it a factory.

use std::path::PathBuf;
use std::sync::Arc;

use crate::Backend;

/// Builds the backends a thread can run on.
pub trait BackendFactory: Send + Sync {
    /// The backend every thread runs on unless it names another (Claude
    /// Code), running `program`.
    fn default_backend(&self, program: PathBuf) -> Arc<dyn Backend>;

    /// The ids of the other built-in backends, in the order they are listed.
    /// `claude` is never one of them: it is [`BackendFactory::default_backend`],
    /// and is skipped if listed.
    fn built_in(&self) -> &[&str];

    /// Built-in backend `id` running `program`; `None`: its usual program,
    /// looked for on the PATH. `None` if `id` is not one of
    /// [`BackendFactory::built_in`].
    fn backend(&self, id: &str, program: Option<PathBuf>) -> Option<Arc<dyn Backend>>;

    /// A custom ACP agent: `command` is its program and arguments. `None` if
    /// this factory builds no ACP agent.
    fn acp(
        &self,
        id: &str,
        name: &str,
        command: &[String],
        env: &[(String, String)],
    ) -> Option<Arc<dyn Backend>>;

    /// Something wrong in the backends' settings that the user should see
    /// later (the server writes it to its log). Dropped by default.
    fn warn(&self, _message: &str) {}
}
