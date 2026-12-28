//! [`Commands`]: the generated `CommandsService` over the command table.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use h7_services_api::commands::CommandsService;
use h7_services_api::errors::CommandsError;
use h7_services_api::pb::commands::{
    ListReply, ListRequest, LogReply, LogRequest, RunReply, RunRequest, StopReply, StopRequest,
    UpdateReadyReply, UpdateReadyRequest,
};
use h7_services_api::rt::{BoxFuture, ServiceError};

use crate::builtin::{self, About};
use crate::parse::{Line, ParseError, parse};
use crate::plugin_command::{self, PluginCommands};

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

    /// Calls `method` of the plugin service at `plugin/<plugin>`, the same
    /// way. A caller that reaches no plugin fails `h7/command_failed`.
    fn call_plugin<'a>(
        &'a self,
        plugin: &'a str,
        method: &'a str,
        _args: Vec<u8>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ServiceError>> {
        let what = format!("plugin/{plugin} {method}");
        Box::pin(async move { Err(CommandsError::CommandFailed { what }.into()) })
    }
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

/// The server the commands run in, as the `stop` call reaches it.
pub trait Stopper: Send + Sync {
    /// The threads that run a turn or wait for an answer, one line each
    /// (a title, and what it does). Empty when every one is idle.
    fn busy(&self) -> Vec<String>;

    /// Asks the server to stop. It must not stop before this call returns,
    /// so the reply can still go out.
    fn stop(&self);

    /// Shows every client that `version` is ready to switch to (`h7
    /// update`), until the server stops.
    fn update_ready(&self, version: &str);
}

/// The most characters `update_ready` takes as a version.
pub const VERSION_MAX: usize = 64;

/// The commands service.
pub struct Commands {
    about: About,
    log_dir: PathBuf,
    /// Who offers the commands that are not built in; none: no plugin
    /// command runs.
    plugins: Option<Arc<dyn PluginCommands>>,
    stopper: Option<Arc<dyn Stopper>>,
}

impl Commands {
    /// `log_dir` holds `server.log` (Plan 11a's `RotatingLog`), for /log.
    /// It has no [`Stopper`] until [`Commands::with_stopper`]: `stop` then
    /// fails `h7/command_failed`.
    pub fn new(about: About, log_dir: PathBuf) -> Commands {
        Commands {
            about,
            log_dir,
            plugins: None,
            stopper: None,
        }
    }

    /// Runs a name the catalog lists for a plugin as that plugin's command.
    pub fn with_plugins(mut self, plugins: Arc<dyn PluginCommands>) -> Commands {
        self.plugins = Some(plugins);
        self
    }

    /// What `stop` stops.
    pub fn with_stopper(mut self, stopper: Arc<dyn Stopper>) -> Commands {
        self.stopper = Some(stopper);
        self
    }

    /// `stop`: with `if_idle`, only when no thread is busy.
    pub fn stop_server(&self, req: &StopRequest) -> Result<StopReply, CommandsError> {
        let Some(stopper) = &self.stopper else {
            return Err(CommandsError::CommandFailed {
                what: "the server's stop".to_string(),
            });
        };
        if req.if_idle {
            let busy = stopper.busy();
            if !busy.is_empty() {
                return Err(CommandsError::CommandThreadsBusy {
                    threads: busy.join("\n"),
                });
            }
        }
        stopper.stop();
        Ok(StopReply {})
    }

    /// `update_ready`: `version` (trimmed) must be 1 to [`VERSION_MAX`]
    /// characters with no control character.
    pub fn show_update_ready(
        &self,
        req: &UpdateReadyRequest,
    ) -> Result<UpdateReadyReply, CommandsError> {
        let Some(stopper) = &self.stopper else {
            return Err(CommandsError::CommandFailed {
                what: "the server's update notice".to_string(),
            });
        };
        let version = req.version.trim();
        let count = version.chars().count();
        if count == 0 || count > VERSION_MAX || version.chars().any(char::is_control) {
            return Err(CommandsError::CommandUsage {
                usage: format!(
                    "update_ready takes the version: 1 to {VERSION_MAX} characters, no control characters"
                ),
            });
        }
        stopper.update_ready(version);
        Ok(UpdateReadyReply {})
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
        let line = match parse(&req.line) {
            Ok(line) => line,
            Err(ParseError::Unknown(typed)) => return self.run_plugin(req, typed, caller).await,
            Err(e) => return Err(e.into_error()),
        };
        match line {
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

    /// A name that is not built in: the plugin the catalog lists for it
    /// runs it, else it is `h7/command_unknown`.
    async fn run_plugin<C: Caller + ?Sized>(
        &self,
        req: RunRequest,
        typed: String,
        caller: &C,
    ) -> Result<RunReply, CommandsError> {
        let unknown = || CommandsError::CommandUnknown {
            name: typed.clone(),
        };
        let (Some(plugins), Some((name, args))) = (&self.plugins, plugin_command::split(&req.line))
        else {
            return Err(unknown());
        };
        let Some(plugin) = plugins.owner(&name).await else {
            return Err(unknown());
        };
        plugin_command::run(caller, &plugin, &name, args, req.thread.clone()).await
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

    /// Stops the server; the Warden has already checked `server:stop`.
    fn stop<'a>(
        &'a self,
        _ctx: &'a C,
        req: StopRequest,
    ) -> BoxFuture<'a, Result<StopReply, CommandsError>> {
        Box::pin(async move { self.stop_server(&req) })
    }

    /// Shows the update as ready; the Warden has already checked `server:stop`.
    fn update_ready<'a>(
        &'a self,
        _ctx: &'a C,
        req: UpdateReadyRequest,
    ) -> BoxFuture<'a, Result<UpdateReadyReply, CommandsError>> {
        Box::pin(async move { self.show_update_ready(&req) })
    }
}
