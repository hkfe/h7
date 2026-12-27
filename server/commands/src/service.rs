//! [`Commands`]: the generated `CommandsService` over the command table.

use std::path::{Path, PathBuf};

use h7_services_api::commands::CommandsService;
use h7_services_api::errors::CommandsError;
use h7_services_api::pb::commands::{
    ListReply, ListRequest, LogReply, LogRequest, RunReply, RunRequest,
};
use h7_services_api::rt::{BoxFuture, ServiceError};

use crate::builtin::{self, About};
use crate::parse::{Line, parse};

/// How a command reaches another service: by schema key and method, with
/// the caller's own grant (the actor's call context implements it, Task 5),
/// so the Warden checks the person who typed the command, not the commands
/// service. Returns the encoded reply message.
pub trait Caller: Send + Sync {
    fn call<'a>(
        &'a self,
        service: &'a str,
        method: &'a str,
        args: Vec<u8>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ServiceError>>;
}

/// A caller that reaches nothing: every call fails `h7/command_failed`.
pub struct NoCaller;

impl Caller for NoCaller {
    fn call<'a>(
        &'a self,
        service: &'a str,
        method: &'a str,
        _args: Vec<u8>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ServiceError>> {
        let what = format!("{service}.{method}");
        Box::pin(async move { Err(CommandsError::CommandFailed { what }.into()) })
    }
}

/// The commands service.
pub struct Commands {
    about: About,
    log_dir: PathBuf,
}

impl Commands {
    /// `log_dir` holds `server.log` (Plan 11a's `RotatingLog`), for /log.
    pub fn new(about: About, log_dir: PathBuf) -> Commands {
        Commands { about, log_dir }
    }

    pub fn about(&self) -> &About {
        &self.about
    }

    pub fn log_dir(&self) -> &Path {
        &self.log_dir
    }

    /// Runs one line; `caller` reaches other services for it.
    pub async fn run_line<C: Caller + ?Sized>(
        &self,
        req: RunRequest,
        caller: &C,
    ) -> Result<RunReply, CommandsError> {
        match parse(&req.line).map_err(|e| e.into_error())? {
            Line::Help => Ok(builtin::help()),
            Line::Quit => Ok(builtin::quit()),
            Line::Version => Ok(builtin::version(
                &self.about,
                req.client.as_ref(),
                req.thread.as_deref(),
            )),
            Line::Log(q) => crate::log::run(&q, caller).await.map(builtin::show),
            Line::Plugin(verb) => crate::plugin::run(verb, caller).await.map(builtin::show),
        }
    }
}

impl<C: Caller + ?Sized> CommandsService<C> for Commands {
    fn list<'a>(
        &'a self,
        _ctx: &'a C,
        _req: ListRequest,
    ) -> BoxFuture<'a, Result<ListReply, CommandsError>> {
        Box::pin(async move { Ok(builtin::list()) })
    }

    fn run<'a>(
        &'a self,
        ctx: &'a C,
        req: RunRequest,
    ) -> BoxFuture<'a, Result<RunReply, CommandsError>> {
        Box::pin(self.run_line(req, ctx))
    }

    /// Reads `server.log`; the Warden has already checked `logs:read`.
    fn log<'a>(
        &'a self,
        _ctx: &'a C,
        req: LogRequest,
    ) -> BoxFuture<'a, Result<LogReply, CommandsError>> {
        Box::pin(async move {
            let q = crate::log::query(&req)?;
            crate::log::read(&self.log_dir, &q).map(|text| LogReply { text })
        })
    }
}
