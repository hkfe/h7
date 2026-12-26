//! H7's own MCP server on a launch (design spec 10.1): the server says,
//! for each launch of a thread, whether the CLI gets H7's tools, and the
//! session keeps what holds that launch's token for as long as its CLI
//! runs.

use std::any::Any;
use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use h7_backend::{Approval, Driver, Image, McpServer, Written};
use serde_json::Value;

/// What a launch keeps alive while its CLI runs: dropping it revokes the
/// launch's token and removes its config file.
pub type McpHold = Box<dyn Any + Send>;

/// Where a session gets H7's MCP server for a launch.
pub trait McpTools: Send + Sync {
    /// The server for one launch of `thread` in `cwd` on `backend` (its
    /// id) running `program`, and what holds its token; `None` when the
    /// thread gets no tools (no plugin serves any there, or the CLI cannot
    /// take them). Called off the session's lock: it may write a file or
    /// ask the CLI's `--help`.
    fn prepare(
        &self,
        thread: &str,
        cwd: &Path,
        backend: &str,
        program: Option<&Path>,
    ) -> Option<(McpServer, McpHold)>;
}

/// A session's source of H7's server, and its thread id once the hub
/// gave it one.
#[derive(Clone)]
pub(crate) struct McpSource {
    pub tools: Arc<dyn McpTools>,
    pub thread: Arc<OnceLock<String>>,
}

impl McpSource {
    /// The server for a launch, if the thread has an id and tools.
    pub fn prepare(
        &self,
        cwd: &Path,
        backend: &str,
        program: Option<&Path>,
    ) -> Option<(McpServer, McpHold)> {
        let thread = self.thread.get()?;
        self.tools.prepare(thread, cwd, backend, program)
    }
}

/// A running CLI with the hold of its MCP launch: the token lives exactly
/// as long as the driver does.
pub(crate) struct WithMcp {
    pub driver: Box<dyn Driver>,
    pub _hold: McpHold,
}

impl Driver for WithMcp {
    fn send(&mut self, text: &str, images: &[Image]) -> io::Result<()> {
        self.driver.send(text, images)
    }

    fn approve(
        &mut self,
        request_id: &str,
        input: &Value,
        approval: Approval,
        then_mode: Option<&str>,
    ) -> io::Result<()> {
        self.driver.approve(request_id, input, approval, then_mode)
    }

    fn answer(
        &mut self,
        request_id: &str,
        input: &Value,
        answers: &BTreeMap<String, String>,
    ) -> io::Result<()> {
        self.driver.answer(request_id, input, answers)
    }

    fn interrupt(&mut self) -> io::Result<()> {
        self.driver.interrupt()
    }

    fn steers(&self) -> bool {
        self.driver.steers()
    }

    fn steer(&mut self, id: &str, text: &str, images: &[Image]) -> io::Result<()> {
        self.driver.steer(id, text, images)
    }

    fn set_model(&mut self, model: &str) -> io::Result<()> {
        self.driver.set_model(model)
    }

    fn set_mode(&mut self, mode: &str) -> io::Result<()> {
        self.driver.set_mode(mode)
    }

    fn set_stall_timeout(&mut self, stall: Duration) {
        self.driver.set_stall_timeout(stall);
    }

    fn stop(self: Box<Self>) {
        let this = *self;
        this.driver.stop();
    }

    fn stop_within(self: Box<Self>, grace: Duration) -> bool {
        let this = *self;
        this.driver.stop_within(grace)
    }

    fn last_sent(&self) -> Option<Arc<dyn Written>> {
        self.driver.last_sent()
    }
}
