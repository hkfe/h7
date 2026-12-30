//! What is known of each login's state: the folder is looked at every time,
//! the provider's program is asked only by `check`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use h7_accounts::{Accounts as Book, AccountsError, is_main};
use h7_services_api::rt::BoxFuture;
use tokio::sync::Semaphore;
use tokio::time::Instant;

/// How long a program's answer counts.
pub const FRESH: Duration = Duration::from_secs(60);
/// How long a program has to answer.
pub const ASK_LIMIT: Duration = Duration::from_secs(10);
/// How long a login folder has to answer: it may be on a network disk.
pub const LOOK_LIMIT: Duration = Duration::from_secs(2);
/// How many programs run at once.
pub const AT_ONCE: usize = 8;
/// How long a check may ask in all: a client's call ends after 30 s. Then
/// what is known so far is the answer. It counts for a while, so the next
/// check goes on with the others.
pub const CHECK_LIMIT: Duration = Duration::from_secs(20);

/// What a login can be used for, as far as anyone can say.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    LoginSaved,
    SignedOut,
    NotReady,
    Missing,
    #[default]
    Unknown,
}

/// Who pays for what runs on a login.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Billing {
    Plan,
    PerToken,
    #[default]
    Unknown,
}

impl State {
    pub fn word(self) -> &'static str {
        match self {
            State::LoginSaved => "login_saved",
            State::SignedOut => "signed_out",
            State::NotReady => "not_ready",
            State::Missing => "missing",
            State::Unknown => "unknown",
        }
    }
}

impl Billing {
    pub fn word(self) -> &'static str {
        match self {
            Billing::Plan => "plan",
            Billing::PerToken => "per_token",
            Billing::Unknown => "unknown",
        }
    }
}

/// All H7 takes from a provider's program: two words, never an address or
/// anything else it printed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Answer {
    pub state: State,
    pub billing: Billing,
}

/// Asks a provider's program whether a login is saved.
pub trait AskLogin: Send + Sync + 'static {
    /// `folder` is an added account's; `None` is the main login. Dropping
    /// the future must end the program. No clear answer is
    /// [`State::Unknown`].
    fn ask(&self, backend: &str, folder: Option<PathBuf>) -> BoxFuture<'static, Answer>;
}

/// A state, and whether asking changed it.
pub(crate) struct Known {
    pub answer: Answer,
    pub changed: bool,
}

pub(crate) struct States {
    ask: Arc<dyn AskLogin>,
    running: Semaphore,
    logins: Mutex<HashMap<String, Arc<Login>>>,
    marked: AtomicBool,
}

struct Login {
    /// One look at the folder at a time: one that hangs holds one thread.
    looking: Arc<Semaphore>,
    /// One program at a time; those who wait share its answer.
    asking: tokio::sync::Mutex<()>,
    last: Mutex<Option<Last>>,
}

struct Last {
    of: Version,
    at: Instant,
    answer: Answer,
}

/// A new sign-in or another folder makes an old answer worthless.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
struct Version {
    folder: Option<PathBuf>,
    login: u64,
}

impl Login {
    fn last(&self, of: &Version, within: Option<Duration>) -> Option<Answer> {
        let last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        last.as_ref()
            .filter(|l| l.of == *of && within.is_none_or(|w| l.at.elapsed() < w))
            .map(|l| l.answer)
    }
}

impl States {
    pub fn new(ask: Arc<dyn AskLogin>) -> States {
        States {
            ask,
            running: Semaphore::new(AT_ONCE),
            logins: Mutex::default(),
            marked: AtomicBool::new(false),
        }
    }

    /// A state changed: the next look of the watcher tells clients.
    pub fn mark(&self) {
        self.marked.store(true, Ordering::Release);
    }

    pub fn take_mark(&self) -> bool {
        self.marked.swap(false, Ordering::AcqRel)
    }

    /// The state of the login `id`; its program is asked when there is a
    /// time `ask` until which that may take.
    pub async fn of(&self, book: Arc<Book>, id: &str, ask: Option<Instant>) -> Known {
        let login = self.login(id);
        let version = match book.get(id) {
            _ if is_main(id) => Version::default(),
            Some(account) => Version {
                folder: Some(account.folder.clone()),
                login: account.login.into(),
            },
            None => return known(State::Missing),
        };
        let backend = id.split('.').next().unwrap_or_default().to_owned();
        if !is_main(id)
            && let Some(state) = look(&login, book, id.to_owned()).await
        {
            return known(state);
        }
        if let Some(until) = ask {
            let asked = self.ask(&login, &backend, &version);
            if let Ok(known) = tokio::time::timeout_at(until, asked).await {
                return known;
            }
        }
        Known {
            answer: login.last(&version, None).unwrap_or_default(),
            changed: false,
        }
    }

    /// The answer of the login's program, or one that is still fresh.
    async fn ask(&self, login: &Login, backend: &str, version: &Version) -> Known {
        let _one = login.asking.lock().await;
        if let Some(answer) = login.last(version, Some(FRESH)) {
            return Known {
                answer,
                changed: false,
            };
        }
        let before = login.last(version, None).unwrap_or_default();
        let answer = match self.running.acquire().await {
            Ok(_slot) => {
                let asked = self.ask.ask(backend, version.folder.clone());
                let answer = tokio::time::timeout(ASK_LIMIT, asked).await;
                answer.unwrap_or_default()
            }
            Err(_) => Answer::default(),
        };
        *login.last.lock().unwrap_or_else(PoisonError::into_inner) = Some(Last {
            of: version.clone(),
            at: Instant::now(),
            answer,
        });
        Known {
            answer,
            changed: answer != before,
        }
    }

    fn login(&self, id: &str) -> Arc<Login> {
        let mut logins = self.logins.lock().unwrap_or_else(PoisonError::into_inner);
        let new = || {
            Arc::new(Login {
                looking: Arc::new(Semaphore::new(1)),
                asking: tokio::sync::Mutex::new(()),
                last: Mutex::default(),
            })
        };
        logins.entry(id.to_owned()).or_insert_with(new).clone()
    }
}

fn known(state: State) -> Known {
    Known {
        answer: Answer {
            state,
            ..Answer::default()
        },
        changed: false,
    }
}

/// What the folder already says; `None`: nothing speaks against the login.
async fn look(login: &Login, book: Arc<Book>, id: String) -> Option<State> {
    let look = async {
        let slot = login.looking.clone().acquire_owned().await.ok()?;
        tokio::task::spawn_blocking(move || {
            let _slot = slot;
            match book.usable(&id) {
                Ok(_) => None,
                Err(AccountsError::NotReady { .. }) => Some(State::NotReady),
                Err(_) => Some(State::Missing),
            }
        })
        .await
        .unwrap_or(Some(State::Unknown))
    };
    let looked = tokio::time::timeout(LOOK_LIMIT, look).await;
    looked.unwrap_or(Some(State::Unknown))
}
