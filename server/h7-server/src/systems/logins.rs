//! The user's logins in the server: the shield over them, the accounts
//! service, and the provider's own program asked who is signed in.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use h7_accounts::{AccountsFile, Provider, Shield};
use h7_backend_contract::{BackendManifest, EnvChanges};
use h7_backend_runtime::login::{self, SignedIn, Status};
use h7_kernel::Address;
use h7_kernel::notice::{Notice, NoticeSink};
use h7_services_api::pb::accounts::ChangedEvent;
use h7_services_api::pb::catalog as cat;
use h7_services_api::rt::BoxFuture;
use h7_services_host::Subscriptions;
use h7_svc_accounts::{ASK_LIMIT, Accounts, Answer, AskLogin, Billing, Change, State};
use h7_svc_catalog::Catalog;
use h7_threads::logins::Logins;
use prost::Message;
use tokio::sync::Notify;

use super::services::backend_manifests;
use crate::error::ServerError;

/// The notice that an account, a default or an agreement changed.
pub const CHANGED: &str = h7_errors::codes::ACCOUNT_LIST_CHANGED.as_str();
const CHANGED_NEXT: &str =
    "nothing to do if it was you; else look at h7 account list and h7 account agreed";

/// How each backend keeps its logins, for the [`Shield`]. `env` reads this
/// server's environment.
pub fn providers(
    manifests: &[BackendManifest],
    env: impl Fn(&str) -> Option<OsString>,
) -> Vec<Provider> {
    let with_accounts = manifests
        .iter()
        .filter_map(|m| Some((m, m.accounts.as_ref()?)));
    with_accounts
        .map(|(manifest, accounts)| {
            let backend = manifest.backend.id.clone();
            let below = |value: &String| {
                let (_folder, rest) = value.split_once('/')?;
                rest.split('/').next().map(str::to_lowercase)
            };
            let now = env(&accounts.folder_env).map(PathBuf::from);
            let now = now.filter(|path| path.is_absolute());
            let usual = accounts.default_folder.as_ref();
            let usual = usual.and_then(|f| Some(std::env::home_dir()?.join(f)));
            Provider {
                login_files: accounts.login_files.clone(),
                login_folders: accounts.set_env.values().filter_map(below).collect(),
                main: usual.into_iter().chain(now).collect(),
                backend,
            }
        })
        .collect()
}

/// The shield over the logins of `home`. Without the manifests, which would
/// be a broken build, it still knows the folders.
pub fn shield(home: &Path) -> Arc<Shield> {
    let manifests = backend_manifests().unwrap_or_default();
    let providers = providers(&manifests, |name| std::env::var_os(name));
    Arc::new(Shield::new(home, providers))
}

/// The accounts service over `home`.
pub fn accounts(home: &Path) -> Result<Arc<Accounts>, ServerError> {
    let ask = StatusCommand::new(home, backend_manifests()?);
    let backends = ask.backends();
    let file = AccountsFile::new(home);
    Ok(Arc::new(Accounts::new(file, backends, Arc::new(ask))))
}

/// What the accounts watcher does with a change: clients read the list
/// again, and the user is told what kind of change it was.
pub fn tell(
    at: Address,
    subs: Arc<Subscriptions>,
    notices: Arc<dyn NoticeSink>,
) -> impl Fn(&[Change]) {
    move |changes| {
        subs.publish(&at, "changed", &ChangedEvent {}.encode_to_vec());
        for change in changes {
            notices.notice(Notice::new(
                CHANGED,
                at.clone(),
                change.text(),
                CHANGED_NEXT,
            ));
        }
    }
}

/// Gives the catalog the names of the user's added accounts, each time
/// `changed` says so. Never ends.
pub fn name_accounts(
    home: &Path,
    catalog: Arc<Catalog>,
    changed: Arc<Notify>,
) -> impl Future<Output = ()> + use<> {
    let file = AccountsFile::new(home);
    async move {
        loop {
            changed.notified().await;
            let file = file.clone();
            let read = tokio::task::spawn_blocking(move || file.read());
            // A file that cannot be read keeps the names it had.
            let Ok(Ok(book)) = read.await else { continue };
            let mut named = BTreeMap::<String, Vec<cat::Account>>::new();
            for account in book.all().iter().filter(|a| !a.removed) {
                let Some((backend, id)) = account.id.as_str().split_once('.') else {
                    continue;
                };
                named
                    .entry(backend.to_owned())
                    .or_default()
                    .push(cat::Account {
                        id: id.to_owned(),
                        label: account.name.clone(),
                    });
            }
            if let Err(e) = catalog.name_accounts(named).await {
                tracing::warn!(code = %e.code, "the catalog did not take the accounts' names: {}", e.message);
            }
        }
    }
}

/// Runs each backend's own status command, in the environment a session on
/// that login gets.
pub struct StatusCommand {
    /// Its `config.toml` may name the program.
    home: PathBuf,
    manifests: Vec<BackendManifest>,
    logins: Arc<Logins>,
    own: EnvChanges,
}

impl StatusCommand {
    /// Keeps the backends that can have several logins.
    pub fn new(home: &Path, mut manifests: Vec<BackendManifest>) -> StatusCommand {
        manifests.retain(|m| m.accounts.is_some() && m.install.is_some());
        StatusCommand {
            home: home.to_path_buf(),
            manifests,
            logins: Logins::open(home, std::env::vars_os()),
            own: EnvChanges::new(),
        }
    }

    /// Sets or removes variables for the programs (a PATH with fakes).
    #[must_use]
    pub fn with_env(mut self, own: EnvChanges) -> StatusCommand {
        self.own = own;
        self
    }

    pub fn backends(&self) -> Vec<String> {
        let ids = self.manifests.iter().map(|m| m.backend.id.clone());
        ids.collect()
    }
}

impl AskLogin for StatusCommand {
    fn ask(&self, backend: &str, folder: Option<PathBuf>) -> BoxFuture<'static, Answer> {
        let manifest = self.manifests.iter().find(|m| m.backend.id == backend);
        let manifest = manifest.map(|m| crate::programs::with_program(&self.home, m.clone()));
        let (logins, own) = (self.logins.clone(), self.own.clone());
        Box::pin(async move {
            let Some(manifest) = manifest else {
                return Answer::default();
            };
            let status = logins.status(&manifest, folder.as_deref(), &own, ASK_LIMIT);
            let status = status.await;
            status.map_or_else(Answer::default, |s| answer(&s))
        })
    }
}

fn answer(said: &Status) -> Answer {
    Answer {
        state: match said.signed_in {
            SignedIn::Yes => State::LoginSaved,
            SignedIn::No => State::SignedOut,
            SignedIn::Unknown => State::Unknown,
        },
        billing: match said.billing {
            login::Billing::Plan => Billing::Plan,
            login::Billing::PerToken => Billing::PerToken,
            login::Billing::Unknown => Billing::Unknown,
        },
    }
}
