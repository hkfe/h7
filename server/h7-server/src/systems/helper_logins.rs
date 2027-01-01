//! The logins of helper calls (`backends.complete`): which one a thread is
//! on now, and the launch of a helper's CLI on it.
//!
//! A helper (`helpers.rs`) starts its CLI with what [`HelperLogins::place`]
//! returns, and with nothing else: a launch it makes itself has the
//! environment of the main login.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use h7_accounts::AccountsError;
use h7_backend_contract::BackendManifest;
use h7_backend_runtime::{LaunchSpec, SessionStart};
use h7_kernel::Address;
use h7_services_api::rt::{BoxFuture, ServiceError};
use h7_services_host::internal;
use h7_store::catchup::CatchUp;
use h7_store::store::Store;
use h7_svc_backends::{Login, Logins};
use h7_threads::ThreadError;
use h7_threads::facts::SchemaFacts;
use h7_threads::logins::Logins as Accounts;
use h7_threads::seen::seen_by;
use h7_threads::state::ThreadState;

use super::plan_limits::{moved_to, moves};

/// Log entries read at a time.
const PAGE: usize = 512;

/// A thread as far as its log was read, and the login it was on there.
struct Read {
    state: ThreadState,
    on: Option<String>,
}

pub struct HelperLogins {
    store: Arc<Store>,
    logins: Arc<Accounts>,
    backends: BTreeMap<String, BackendManifest>,
    read: Mutex<HashMap<String, Read>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Without the folder's path: a plugin may be asking.
fn told(e: &AccountsError) -> ServiceError {
    ServiceError::new(e.code(), e.without_paths(), e.next_step())
}

fn refused(e: &ThreadError) -> ServiceError {
    ServiceError::new(e.code(), e.to_string(), e.next_step())
}

impl HelperLogins {
    /// `logins` are the ones the threads start on.
    pub fn new(
        store: Arc<Store>,
        logins: Arc<Accounts>,
        manifests: Vec<BackendManifest>,
    ) -> HelperLogins {
        HelperLogins {
            store,
            logins,
            backends: manifests
                .into_iter()
                .map(|m| (m.backend.id.clone(), m))
                .collect(),
            read: Mutex::new(HashMap::new()),
        }
    }

    /// `spec` on `login`, checked now: call it when the process is about to
    /// start, not when the call was queued. An error is final, and nothing
    /// may start then.
    pub async fn place(&self, login: &Login, spec: LaunchSpec) -> Result<LaunchSpec, ServiceError> {
        let id = login.id().to_owned();
        if let Some(thread) = login.thread() {
            let on = self.read_login(thread).await?;
            if on.as_deref() != Some(login.id()) {
                return Err(ServiceError::new(
                    h7_errors::codes::BACKENDS_NO_HELPER.as_str(),
                    "the thread moved to another account while the call waited",
                    "try again",
                ));
            }
        }
        let manifest = self
            .backends
            .get(login.backend())
            .cloned()
            .ok_or_else(|| told(&AccountsError::UnknownId(id.clone())))?;
        // The same checks as for a session of the thread.
        let checked = self.logins.check(&manifest, &id).await;
        let account = checked.map_err(|e| told(&e))?;
        let pays = self.logins.pays_itself(&manifest, &id, &spec.cwd).await;
        pays.map_err(|e| refused(&e))?;
        let Some(account) = account else {
            let env = manifest.without_nested(&spec.env);
            return Ok(LaunchSpec { env, ..spec });
        };
        let mut start = SessionStart::new(login.id(), &spec.cwd);
        start.env = spec.env;
        start.secrets = spec.secrets;
        let (mut start, _) = start
            .on_account(&manifest, &account.folder, self.logins.inherited())
            .map_err(|e| {
                ServiceError::new(
                    h7_errors::codes::ACCOUNT_MISSING.as_str(),
                    e.to_string(),
                    "see /account",
                )
            })?;
        // A helper always names its model.
        let table = manifest.accounts.iter();
        for (name, value) in table.flat_map(|t| &t.model_env) {
            start.env.insert(name.clone(), Some(value.clone()));
        }
        Ok(LaunchSpec {
            env: start.env,
            secrets: start.secrets,
            ..spec
        })
    }

    /// The login `thread` is on, once the user agreed that it gets the text
    /// of the thread that it does not have yet. Reads on from where the last
    /// call stopped. Not from what a follower remembers: it can be behind a
    /// move.
    async fn read_login(&self, thread: &Address) -> Result<Option<String>, ServiceError> {
        let key = thread.to_string();
        let start = || Read {
            state: ThreadState::new(thread),
            on: None,
        };
        let known = lock(&self.read).remove(&key);
        let mut at = known.unwrap_or_else(start);
        loop {
            let (seq, hash) = (at.state.head_seq, at.state.head_hash);
            let got = self
                .store
                .logs()
                .catch_up(thread, seq, hash, PAGE)
                .await
                .map_err(|e| internal(format!("reading the thread's log failed: {e}")))?;
            match got {
                CatchUp::Entries { entries, more } => {
                    for e in &entries {
                        at.state.apply(thread, &e.entry, e.hash, &SchemaFacts);
                        if moves(e) {
                            // One that cannot be read leaves the login
                            // unknown, never the one before.
                            at.on = moved_to(e);
                        }
                    }
                    if !more || entries.is_empty() {
                        break;
                    }
                }
                // Another log than the one read before.
                _ if seq > 0 => at = start(),
                _ => break,
            }
        }
        let Some(on) = at.on.clone() else {
            return Ok(None);
        };
        let asked = self.agreed(&at.state, &on).await;
        lock(&self.read).insert(key, at);
        asked.map(|()| Some(on))
    }

    /// Whether the text of a thread may go to `on`, the login it is on. A
    /// login that has the conversation already may get it again, unless
    /// another person or folder took it over since.
    async fn agreed(&self, state: &ThreadState, on: &str) -> Result<(), ServiceError> {
        let person = self.logins.person_now(on).await.map_err(|e| told(&e))?;
        if !state.handoff() && person == state.person {
            return Ok(());
        }
        let seen = seen_by(&self.store, &SchemaFacts, state).await;
        let seen = seen.map_err(|e| refused(&e))?;
        let agreed = self.logins.agreed(&seen, on).await;
        agreed.map_err(|e| refused(&e))
    }
}

impl Logins for HelperLogins {
    fn login_of<'a>(
        &'a self,
        thread: &'a Address,
    ) -> BoxFuture<'a, Result<Option<String>, ServiceError>> {
        Box::pin(self.read_login(thread))
    }

    fn any_added(&self) -> BoxFuture<'_, Result<bool, ServiceError>> {
        Box::pin(async { self.logins.any_added().await.map_err(|e| told(&e)) })
    }
}
