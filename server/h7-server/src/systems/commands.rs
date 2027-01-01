//! The built-in commands (spec 12) as a system: the commands actor at
//! `<node>/svc/commands` and its classifier. Its `stop` call flips the
//! server's [`StopSwitch`] (`h7 stop`). A name that is not built in but
//! that the catalog lists for a plugin runs as that plugin's command; an
//! agent skill of the thread's provider goes to the agent. `/model`,
//! `/mode`, `/effort` and `/backend` read the catalog and the thread's
//! node in the state tree.

use std::sync::{Arc, Weak};

use h7_commands::actor::{CommandsFactory, address};
use h7_commands::catalog_cmds::{CatalogFacts, ThreadFacts};
use h7_commands::plugin_command::PluginCommands;
use h7_commands::{About, Commands};
use h7_kernel::store::BoxFuture;
use h7_kernel::{AddrPattern, Address, Body};
use h7_services_api::pb::catalog::{ProviderSetEvent, SelectedEvent};
use h7_services_api::pb::thread::Route as ThreadRoute;
use h7_statetree::Value;
use h7_statetree::replicator::Replicator;
use h7_statetree::traits::TreeRead;
use h7_warden::Classify;

use super::services::ServicesSystem;
use super::{Route, SchemaClassify, System, SystemCtx};
use crate::boot::Booted;
use crate::error::ServerError;
use crate::node::Core;
use crate::stop::{ServerStopper, StopSwitch};

/// `svc/commands`: `Tool { name: <the schema's requires.tool> }`.
pub const COMMANDS_CLASSIFY: SchemaClassify = SchemaClassify::new(&[Route::Svc("commands")]);

pub struct CommandsSystem {
    about: About,
    log_dir: std::path::PathBuf,
    switch: StopSwitch,
    /// Who offers the commands that are not built in.
    plugins: Option<Arc<dyn PluginCommands>>,
    /// The services whose catalog `/model /mode /effort /backend` read.
    services: Option<Weak<ServicesSystem>>,
}

impl CommandsSystem {
    pub fn new(booted: &Booted) -> CommandsSystem {
        CommandsSystem {
            about: About::of_this_build(env!("CARGO_PKG_VERSION")),
            log_dir: booted.log_dir.clone(),
            switch: booted.stop.clone(),
            plugins: None,
            services: None,
        }
    }

    /// Also runs the plugin commands the catalog of `services` lists.
    pub fn with_catalog(booted: &Booted, services: &Arc<ServicesSystem>) -> CommandsSystem {
        CommandsSystem {
            plugins: Some(Arc::new(CatalogCommands(Arc::downgrade(services)))),
            services: Some(Arc::downgrade(services)),
            ..CommandsSystem::new(booted)
        }
    }
}

/// Who offers a command, from the catalog's merged commands list, read
/// when the command runs (the services system builds the catalog after
/// this system is made). Weak: the commands actor lives in the kernel's
/// routes, and the services must not be kept alive by it.
struct CatalogCommands(Weak<ServicesSystem>);

impl PluginCommands for CatalogCommands {
    fn owner<'a>(&'a self, name: &'a str) -> h7_services_api::rt::BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            let catalog = self.0.upgrade()?.catalog()?;
            match catalog.command_source(name).await {
                Ok(source) => source?.strip_prefix("plugin:").map(str::to_owned),
                Err(e) => {
                    tracing::warn!(code = %e.code, "the catalog's commands could not be read: {}", e.message);
                    None
                }
            }
        })
    }

    fn is_skill<'a>(
        &'a self,
        thread: Option<&'a str>,
        name: &'a str,
    ) -> h7_services_api::rt::BoxFuture<'a, bool> {
        Box::pin(async move {
            let Some(catalog) = self.0.upgrade().and_then(|s| s.catalog()) else {
                return false;
            };
            match catalog.is_skill(thread, name).await {
                Ok(skill) => skill,
                Err(e) => {
                    tracing::warn!(code = %e.code, "the catalog's skills could not be read: {}", e.message);
                    false
                }
            }
        })
    }

    fn own_name<'a>(&'a self, name: &'a str) -> h7_services_api::rt::BoxFuture<'a, String> {
        Box::pin(async move {
            let Some(catalog) = self.0.upgrade().and_then(|s| s.catalog()) else {
                return name.to_owned();
            };
            match catalog.own_name(name).await {
                Ok(own) => own,
                Err(e) => {
                    tracing::warn!(code = %e.code, "the catalog's commands could not be read: {}", e.message);
                    name.to_owned()
                }
            }
        })
    }
}

/// What the catalog's built-ins read: providers and picks from the
/// catalog, a thread from its node in the state tree (title, folder,
/// agent, whether it has a session, its route, the route that waits and
/// the size of its history).
struct ServerCatalog {
    services: Weak<ServicesSystem>,
    replicator: Replicator,
}

fn text(v: Option<&Value>) -> String {
    v.and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// A `thread.Route` prop, which the tree keeps as its encoded bytes.
fn route(v: Option<&Value>) -> Option<ThreadRoute> {
    match v? {
        Value::Bytes(b) => <ThreadRoute as prost::Message>::decode(b.as_ref()).ok(),
        _ => None,
    }
}

impl CatalogFacts for ServerCatalog {
    fn thread<'a>(
        &'a self,
        thread: &'a str,
    ) -> h7_services_api::rt::BoxFuture<'a, Option<ThreadFacts>> {
        let facts = thread.parse::<Address>().ok().and_then(|addr| {
            let tree = self.replicator.read();
            // Every thread has its agent from its first entry.
            tree.get(&addr, "backend")?;
            Some(ThreadFacts {
                title: text(tree.get(&addr, "title")),
                cwd: text(tree.get(&addr, "cwd")),
                backend: text(tree.get(&addr, "backend")),
                started: !text(tree.get(&addr, "session_id")).is_empty(),
                route: route(tree.get(&addr, "route")),
                pending: route(tree.get(&addr, "pending_route")),
                history_tokens: tree.get(&addr, "history_tokens").and_then(Value::as_u64),
            })
        });
        Box::pin(async move { facts })
    }

    fn providers(&self) -> h7_services_api::rt::BoxFuture<'_, Vec<ProviderSetEvent>> {
        Box::pin(async move {
            let Some(catalog) = self.services.upgrade().and_then(|s| s.catalog()) else {
                return Vec::new();
            };
            catalog.providers().await.unwrap_or_else(|e| {
                tracing::warn!(code = %e.code, "the catalog's providers could not be read: {}", e.message);
                Vec::new()
            })
        })
    }

    fn selection<'a>(
        &'a self,
        thread: &'a str,
    ) -> h7_services_api::rt::BoxFuture<'a, Option<SelectedEvent>> {
        Box::pin(async move {
            let catalog = self.services.upgrade()?.catalog()?;
            catalog.selection(thread).await.unwrap_or_else(|e| {
                tracing::warn!(code = %e.code, "the catalog's selection could not be read: {}", e.message);
                None
            })
        })
    }
}

impl System for CommandsSystem {
    fn name(&self) -> &'static str {
        "commands"
    }

    fn classify(&self, _core: &Core) -> Option<Arc<dyn Classify<Body>>> {
        Some(Arc::new(COMMANDS_CLASSIFY))
    }

    fn start<'a>(&'a self, ctx: &'a SystemCtx<'a>) -> BoxFuture<'a, Result<(), ServerError>> {
        Box::pin(async move {
            let addr =
                address(&ctx.core.node).map_err(|e| ServerError::start("the commands actor", e))?;
            // The stopper reads busy threads from the state tree, so it is
            // made here, where the replicator is.
            let stopper =
                ServerStopper::new(self.switch.clone(), ctx.replicator.clone(), &ctx.core.node);
            let mut svc = Commands::new(self.about.clone(), self.log_dir.clone())
                .with_stopper(Arc::new(stopper));
            if let Some(plugins) = &self.plugins {
                svc = svc.with_plugins(plugins.clone());
            }
            if let Some(services) = &self.services {
                svc = svc.with_catalog(Arc::new(ServerCatalog {
                    services: services.clone(),
                    replicator: ctx.replicator.clone(),
                }));
            }
            ctx.kernel.register(
                AddrPattern::exact(&addr),
                Arc::new(CommandsFactory::new(Arc::new(svc))),
            );
            Ok(())
        })
    }
}
