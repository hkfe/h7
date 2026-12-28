//! The built-in commands (spec 12) as a system: the commands actor at
//! `<node>/svc/commands` and its classifier. Its `stop` call flips the
//! server's [`StopSwitch`] (`h7 stop`).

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
use crate::stop::{ServerStopper, StopSwitch};

/// `svc/commands`: `Tool { name: <the schema's requires.tool> }`.
pub const COMMANDS_CLASSIFY: SchemaClassify = SchemaClassify::new(&[Route::Svc("commands")]);

pub struct CommandsSystem {
    about: About,
    log_dir: std::path::PathBuf,
    switch: StopSwitch,
}

impl CommandsSystem {
    pub fn new(booted: &Booted) -> CommandsSystem {
        CommandsSystem {
            about: About::of_this_build(env!("CARGO_PKG_VERSION")),
            log_dir: booted.log_dir.clone(),
            switch: booted.stop.clone(),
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
            // The stopper reads busy threads from the state tree, so it is
            // made here, where the replicator is.
            let stopper =
                ServerStopper::new(self.switch.clone(), ctx.replicator.clone(), &ctx.core.node);
            let svc = Commands::new(self.about.clone(), self.log_dir.clone())
                .with_stopper(Arc::new(stopper));
            ctx.kernel.register(
                AddrPattern::exact(&addr),
                Arc::new(CommandsFactory::new(Arc::new(svc))),
            );
            Ok(())
        })
    }
}
