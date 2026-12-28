//! The built-in commands (spec 12) as a system: the commands actor at
//! `<node>/svc/commands` and its classifier. A name that is not built in
//! but that the catalog lists for a plugin runs as that plugin's command.

use std::sync::{Arc, Weak};

use h7_commands::actor::{CommandsFactory, address};
use h7_commands::plugin_command::PluginCommands;
use h7_commands::{About, Commands};
use h7_kernel::store::BoxFuture;
use h7_kernel::{AddrPattern, Body};
use h7_warden::Classify;

use super::services::ServicesSystem;
use super::{Route, SchemaClassify, System, SystemCtx};
use crate::boot::Booted;
use crate::error::ServerError;
use crate::node::Core;

/// `svc/commands`: `Tool { name: <the schema's requires.tool> }`.
pub const COMMANDS_CLASSIFY: SchemaClassify = SchemaClassify::new(&[Route::Svc("commands")]);

pub struct CommandsSystem {
    svc: Arc<Commands>,
}

impl CommandsSystem {
    pub fn new(booted: &Booted) -> CommandsSystem {
        CommandsSystem {
            svc: Arc::new(Self::commands(booted)),
        }
    }

    /// Also runs the plugin commands the catalog of `services` lists.
    pub fn with_catalog(booted: &Booted, services: &Arc<ServicesSystem>) -> CommandsSystem {
        let plugins = Arc::new(CatalogCommands(Arc::downgrade(services)));
        CommandsSystem {
            svc: Arc::new(Self::commands(booted).with_plugins(plugins)),
        }
    }

    fn commands(booted: &Booted) -> Commands {
        let about = About::of_this_build(env!("CARGO_PKG_VERSION"));
        Commands::new(about, booted.log_dir.clone())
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
            ctx.kernel.register(
                AddrPattern::exact(&addr),
                Arc::new(CommandsFactory::new(self.svc.clone())),
            );
            Ok(())
        })
    }
}
