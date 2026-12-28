//! Stopping a running server from a client (`h7 stop`): the commands
//! service's `stop` call flips a [`StopSwitch`], and `serve` stops as on
//! Ctrl-C. The call needs `server:stop`, a named-only tool: the local
//! owner's window has it, a paired device only when the owner names it.

use std::sync::Arc;

use h7_commands::service::Stopper;
use h7_kernel::{AddrPattern, Address};
use h7_statetree::Value;
use h7_statetree::replicator::Replicator;
use h7_statetree::tree::View;
use tokio::sync::watch;

/// Set once a client asked the server to stop; `serve` waits on it.
#[derive(Clone, Debug)]
pub struct StopSwitch {
    tx: Arc<watch::Sender<bool>>,
}

impl Default for StopSwitch {
    fn default() -> StopSwitch {
        StopSwitch::new()
    }
}

impl StopSwitch {
    pub fn new() -> StopSwitch {
        StopSwitch {
            tx: Arc::new(watch::Sender::new(false)),
        }
    }

    /// Asks the server to stop. Asking again changes nothing.
    pub fn request(&self) {
        self.tx.send_replace(true);
    }

    /// Whether a stop was asked for.
    pub fn requested(&self) -> bool {
        *self.tx.borrow()
    }

    /// Resolves once a stop was asked for (at once if it already was).
    pub async fn wait(&self) {
        let mut rx = self.tx.subscribe();
        // The sender lives in `self`, so this only ends on a request.
        let _ = rx.wait_for(|asked| *asked).await;
    }
}

/// The thread statuses that keep `stop` with `if_idle` from stopping.
const BUSY: [(&str, &str); 2] = [
    ("running", "a turn is running"),
    ("waiting", "waits for an answer"),
];

/// The server's [`Stopper`]: busy threads are read from the state tree
/// (`thread/*` nodes whose `status` is running or waiting, as clients
/// see them), a stop flips the switch.
pub struct ServerStopper {
    switch: StopSwitch,
    replicator: Replicator,
    threads: AddrPattern,
}

impl ServerStopper {
    pub fn new(switch: StopSwitch, replicator: Replicator, node: &Address) -> ServerStopper {
        let threads = AddrPattern::parse("thread/*", node).unwrap_or_else(|_| {
            // "thread/*" always parses against a node address.
            AddrPattern::exact(node)
        });
        ServerStopper {
            switch,
            replicator,
            threads,
        }
    }
}

fn text(v: Option<&Value>) -> Option<&str> {
    v.and_then(Value::as_str).filter(|s| !s.is_empty())
}

impl Stopper for ServerStopper {
    fn busy(&self) -> Vec<String> {
        let tree = self.replicator.read();
        let mut out = Vec::new();
        tree.visit(&self.threads, View::Server, &mut |n| {
            let Some(status) = text(n.get("status")) else {
                return;
            };
            let Some((_, doing)) = BUSY.iter().find(|(s, _)| *s == status) else {
                return;
            };
            let name = text(n.get("title")).map_or_else(|| n.addr.to_string(), str::to_string);
            out.push(format!("{name}: {doing}"));
        });
        out
    }

    fn stop(&self) {
        tracing::info!("a client asked the server to stop");
        self.switch.request();
    }
}
