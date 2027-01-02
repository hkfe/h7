//! [`Commands`]: the generated `CommandsService` over the command table.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use h7_services_api::commands::CommandsService;
use h7_services_api::errors::CommandsError;
use h7_services_api::pb::commands::{
    Action, ListReply, ListRequest, LogReply, LogRequest, RunReply, RunRequest, StopReply,
    StopRequest, UpdateReadyReply, UpdateReadyRequest,
};
use h7_services_api::pb::intents::{View, ViewKind};
use h7_services_api::rt::{BoxFuture, ServiceError};

use crate::builtin::{self, About};
use crate::catalog_cmds::{CatalogFacts, Confirmer, Helpers};
use crate::parse::{Line, ParseError, parse};
use crate::plugin::PluginVerb;
use crate::plugin_command::{self, PluginCommands, Run};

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

    /// A call of the thread service to the thread at the address `thread`,
    /// with the caller's own grant too.
    fn call_thread<'a>(
        &'a self,
        _thread: &'a str,
        method: &'a str,
        _args: Vec<u8>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ServiceError>> {
        let what = format!("thread.{method}");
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
    /// What `/account` asked and nobody answered yet.
    asked: crate::account::Asked,
    /// Who offers the commands that are not built in; none: no plugin
    /// command runs.
    plugins: Option<Arc<dyn PluginCommands>>,
    /// What `/model /mode /effort /backend` read; none: they pick what
    /// was typed, and `/backend` finds no agent.
    catalog: Option<Arc<dyn CatalogFacts>>,
    /// Who asks before a risky mode; none: the mode picker opens instead.
    confirmer: Option<Arc<dyn Confirmer>>,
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
            asked: crate::account::Asked::default(),
            plugins: None,
            catalog: None,
            confirmer: None,
            stopper: None,
        }
    }

    /// Runs a name the catalog lists for a plugin as that plugin's command.
    pub fn with_plugins(mut self, plugins: Arc<dyn PluginCommands>) -> Commands {
        self.plugins = Some(plugins);
        self
    }

    /// What the catalog's built-ins read.
    pub fn with_catalog(mut self, catalog: Arc<dyn CatalogFacts>) -> Commands {
        self.catalog = Some(catalog);
        self
    }

    /// Who asks the person before a risky mode is picked.
    pub fn with_confirmer(mut self, confirmer: Arc<dyn Confirmer>) -> Commands {
        self.confirmer = Some(confirmer);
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

    /// Runs one line; `caller` reaches other services for it. Every
    /// answer carries a `CommandReply` with a fresh request id.
    pub async fn run_line<C: Caller + ?Sized>(
        &self,
        req: RunRequest,
        caller: &C,
    ) -> Result<RunReply, CommandsError> {
        let request = builtin::request_id();
        let mut reply = self.settle(req, caller, &request).await?;
        if let Some(r) = reply.reply.as_mut()
            && r.request.is_empty()
        {
            r.request = request;
        }
        Ok(reply)
    }

    async fn settle<C: Caller + ?Sized>(
        &self,
        req: RunRequest,
        caller: &C,
        request: &str,
    ) -> Result<RunReply, CommandsError> {
        // Text that is not a command goes to the agent.
        if !req.line.trim().is_empty() && !req.line.trim_start().starts_with('/') {
            return Ok(builtin::send_to_agent(&req.line));
        }
        let line = match parse(&req.line) {
            Ok(line) => line,
            Err(ParseError::Unknown(typed)) => {
                return self.run_other(req, typed, caller, request).await;
            }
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
            Line::Account(typed) => {
                let thread = req.thread.as_deref().filter(|t| !t.is_empty());
                crate::account::run(&typed, thread, &self.asked, caller)
                    .await
                    .map(builtin::show)
            }
            Line::Log(q) => crate::log::run(&q, caller).await.map(builtin::show),
            Line::Explain(code) => crate::explain::run(&code, caller).await.map(builtin::show),
            Line::Catalog(line) => {
                let helpers = Helpers {
                    facts: self.catalog.as_deref(),
                    confirmer: self.confirmer.as_deref(),
                };
                crate::catalog_cmds::run(
                    line,
                    req.thread.as_deref(),
                    req.caller.as_ref(),
                    helpers,
                    caller,
                )
                .await
            }
            Line::Thread(line) => {
                crate::thread_cmds::run(line, req.thread.as_deref(), caller).await
            }
            Line::Plugin(verb) => {
                // `/plugin log <name>` opens that plugin's log; the rest reply.
                let log_of = match &verb {
                    PluginVerb::Log { name, .. } => Some(name.clone()),
                    _ => None,
                };
                let text = crate::plugin::run(verb, caller).await?;
                Ok(match log_of {
                    Some(name) => {
                        let view = View {
                            plugin_log: Some(name),
                            ..builtin::view(ViewKind::Log)
                        };
                        builtin::handled(text, Action::Show, vec![builtin::open(view)])
                    }
                    None => builtin::show(text),
                })
            }
        }
    }

    /// A name that is not built in: the plugin the catalog lists for it
    /// runs it, an agent skill of the thread's provider goes to the agent,
    /// else it is `h7/command_unknown`. A shadowed name (`/usage:usage`,
    /// `/claude:review`) reaches its plugin or agent by its own name.
    async fn run_other<C: Caller + ?Sized>(
        &self,
        req: RunRequest,
        typed: String,
        caller: &C,
        request: &str,
    ) -> Result<RunReply, CommandsError> {
        let unknown = || CommandsError::CommandUnknown {
            name: typed.clone(),
        };
        let (Some(plugins), Some((name, args))) = (&self.plugins, plugin_command::split(&req.line))
        else {
            return Err(unknown());
        };
        if let Some(plugin) = plugins.owner(&name).await {
            let run = Run {
                thread: req.thread.clone(),
                caller: req.caller.clone(),
                request: request.to_string(),
            };
            let own = plugins.own_name(&name).await;
            return plugin_command::run(caller, &plugin, &own, args, run).await;
        }
        if plugins.is_skill(req.thread.as_deref(), &name).await {
            let own = plugins.own_name(&name).await;
            if own.eq_ignore_ascii_case(&name) {
                return Ok(builtin::send_to_agent(&req.line));
            }
            let line = if args.is_empty() {
                format!("/{own}")
            } else {
                format!("/{own} {args}")
            };
            return Ok(builtin::send_to_agent(&line));
        }
        Err(unknown())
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
