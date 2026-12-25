//! The built-in commands (spec 12) as a system: the commands actor at
//! `<node>/svc/commands` and its classifier.

use std::sync::Arc;

use h7_commands::actor::{CommandsFactory, address};
use h7_commands::{About, Commands};
use h7_kernel::store::BoxFuture;
use h7_kernel::{AddrPattern, Body};
use h7_warden::Classify;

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
        let about = About::of_this_build(env!("CARGO_PKG_VERSION"));
        CommandsSystem {
            svc: Arc::new(Commands::new(about, booted.log_dir.clone())),
        }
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
