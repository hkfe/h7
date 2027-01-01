//! The terminal: questions, and what a Ctrl-C does. While the provider's
//! login has the terminal, Ctrl-C is the login's; at any other moment it
//! ends the command, which first says how to go on.

use std::future::Future;
use std::io::{self, BufRead, Write};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::Notify;

use crate::error::ServerError;

/// The exit code of a command that Ctrl-C ended.
const INTERRUPTED: i32 = 130;

/// How much later than the program this process may see the same Ctrl-C.
const ECHO: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Doing {
    /// Nothing that must be ended with care.
    Own,
    /// A program in the background, to be ended first.
    Asking,
    /// A program that has the terminal and gets the Ctrl-C itself.
    Attached,
}

struct State {
    doing: Doing,
    interrupted: bool,
    /// What the user should know when the command ends early.
    parting: Option<String>,
}

struct Shared {
    state: Mutex<State>,
    stop: Notify,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn interrupt(&self) {
        let mut state = self.state();
        state.interrupted = true;
        match state.doing {
            Doing::Attached => {}
            Doing::Asking => self.stop.notify_one(),
            Doing::Own => leave(state.parting.as_deref()),
        }
    }
}

fn leave(parting: Option<&str>) -> ! {
    println!();
    if let Some(parting) = parting {
        println!("{parting}");
    }
    let _ = io::stdout().flush();
    std::process::exit(INTERRUPTED)
}

/// Asks for a line. None: no terminal, or one that was closed.
pub(super) fn line(question: &str) -> Option<String> {
    print!("{question} ");
    let _ = io::stdout().flush();
    let mut answer = String::new();
    match io::stdin().lock().read_line(&mut answer) {
        Ok(1..) => Some(answer.trim().to_owned()),
        Ok(0) | Err(_) => {
            println!();
            None
        }
    }
}

pub(super) struct Terminal {
    runtime: tokio::runtime::Runtime,
    shared: Arc<Shared>,
}

impl Terminal {
    pub(super) fn new() -> Result<Terminal, ServerError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .map_err(|e| ServerError::start("the runtime", e))?;
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                doing: Doing::Own,
                interrupted: false,
                parting: None,
            }),
            stop: Notify::new(),
        });
        // Listening from here on, not from the task's first turn. Where it
        // cannot listen, a Ctrl-C ends the command as it always does.
        let guard = runtime.enter();
        #[cfg(unix)]
        let listening = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt());
        #[cfg(windows)]
        let listening = tokio::signal::windows::ctrl_c();
        drop(guard);
        if let Ok(mut interrupts) = listening {
            let shared = shared.clone();
            runtime.spawn(async move {
                while interrupts.recv().await.is_some() {
                    shared.interrupt();
                }
            });
        }
        Ok(Terminal { runtime, shared })
    }

    /// What to say if the command is ended from here on.
    pub(super) fn parting(&self, text: Option<String>) {
        self.shared.state().parting = text;
    }

    /// Runs a program in the background. Ctrl-C drops `work`, which must
    /// end the program, and then the command.
    pub(super) fn asking<T>(&self, work: impl Future<Output = T>) -> T {
        self.shared.state().doing = Doing::Asking;
        let done = self.runtime.block_on(async {
            tokio::select! {
                done = work => Some(done),
                () = self.shared.stop.notified() => None,
            }
        });
        let mut state = self.shared.state();
        state.doing = Doing::Own;
        match done {
            // The Ctrl-C may have come as `work` ended.
            Some(done) if !state.interrupted => done,
            _ => leave(state.parting.as_deref()),
        }
    }

    /// Runs a program that has the terminal. The bool: Ctrl-C was pressed.
    pub(super) fn attached<T>(&self, work: impl Future<Output = T>) -> (T, bool) {
        let _ = io::stdout().flush();
        self.shared.state().doing = Doing::Attached;
        let done = self.runtime.block_on(async {
            let done = work.await;
            // A Ctrl-C reaches the program and this process at once: wait
            // for our own copy, so that it is not taken for a second one.
            tokio::time::sleep(ECHO).await;
            done
        });
        let mut state = self.shared.state();
        state.doing = Doing::Own;
        (done, std::mem::take(&mut state.interrupted))
    }

    /// Asks a yes-or-no question; Enter alone is `enter`. No terminal, or
    /// one that was closed, is a no.
    pub(super) fn yes(&self, question: &str, enter: bool) -> bool {
        let question = format!("{question} {}", if enter { "[Y/n]" } else { "[y/N]" });
        let Some(answer) = line(&question) else {
            return false;
        };
        match answer.to_lowercase().as_str() {
            "" => enter,
            "y" | "yes" => true,
            _ => false,
        }
    }
}
