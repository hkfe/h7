//! The providers this build ships, and the login somebody means.

use std::path::{Path, PathBuf};

use h7_accounts::{Accounts, AccountsError, is_main, name_key, shell_word};
use h7_backend_contract::{Accounts as Table, BackendManifest, Install};

use crate::error::ServerError;

/// A provider that can have several logins.
#[derive(Clone, Copy)]
pub(super) struct Agent<'a> {
    pub(super) manifest: &'a BackendManifest,
    pub(super) table: &'a Table,
    pub(super) install: &'a Install,
}

impl<'a> Agent<'a> {
    fn of(manifest: &'a BackendManifest) -> Option<Agent<'a>> {
        Some(Agent {
            manifest,
            table: manifest.accounts.as_ref()?,
            install: manifest.install.as_ref()?,
        })
    }

    /// "claude"
    pub(super) fn id(&self) -> &'a str {
        &self.manifest.backend.id
    }

    /// "Claude Code"
    pub(super) fn name(&self) -> &'a str {
        &self.manifest.backend.name
    }

    /// The variable that names the login folder, as this process has it.
    pub(super) fn folder_here(&self) -> Option<std::ffi::OsString> {
        std::env::var_os(&self.table.folder_env)
    }

    /// Where the program keeps the main login while that variable is not
    /// set.
    pub(super) fn usual_folder(&self) -> Option<PathBuf> {
        let folder = self.table.default_folder.as_ref()?;
        Some(std::env::home_dir()?.join(folder))
    }

    /// Every folder the main login may be in: the usual one, and for each
    /// other variable an account gets, its usual folder and the one this
    /// process has.
    pub(super) fn main_folders(&self) -> Vec<PathBuf> {
        let home = std::env::home_dir();
        let usual = self.table.default_env.values();
        let usual = usual.filter_map(|folder| Some(home.as_ref()?.join(folder)));
        let here = self.table.set_env.keys().filter_map(std::env::var_os);
        let here = here.map(PathBuf::from).filter(|p| p.is_absolute());
        self.usual_folder()
            .into_iter()
            .chain(usual)
            .chain(here)
            .collect()
    }
}

/// A login: `id` is an account's id, or the provider's own for Main.
#[derive(Clone)]
pub(super) struct Who<'a> {
    pub(super) agent: Agent<'a>,
    pub(super) id: String,
    /// "Main", or the account's name.
    pub(super) name: String,
    /// How it is typed after `h7 account <command>`.
    pub(super) words: String,
}

impl Who<'_> {
    pub(super) fn is_main(&self) -> bool {
        is_main(&self.id)
    }
}

pub(super) struct Agents(Vec<BackendManifest>);

fn same(a: &str, b: &str) -> bool {
    name_key(a) == name_key(b)
}

impl Agents {
    /// Those of this build, with the programs `config.toml` in `home` names.
    pub(super) fn shipped(home: &Path) -> Result<Agents, ServerError> {
        let all = crate::systems::services::backend_manifests()?.into_iter();
        let named = |m| crate::programs::with_program(home, m);
        Ok(Agents(all.map(named).collect()))
    }

    pub(super) fn all(&self) -> impl Iterator<Item = Agent<'_>> {
        self.0.iter().filter_map(Agent::of)
    }

    fn known(&self, word: &str) -> Option<&BackendManifest> {
        let mut all = self.0.iter();
        all.find(|m| same(&m.backend.id, word) || same(&m.backend.name, word))
    }

    /// The provider called `word`: its id or its shown name.
    pub(super) fn agent(&self, word: &str) -> Result<Agent<'_>, ServerError> {
        match self.known(word) {
            Some(manifest) => Agent::of(manifest).ok_or_else(|| {
                ServerError::Usage("This agent has one login here. H7 cannot add another.".into())
            }),
            None => {
                let ids: Vec<&str> = self.all().map(|a| a.id()).collect();
                Err(ServerError::Usage(format!(
                    "There is no provider called {word:?}. Those with accounts are: {}.",
                    ids.join(", ")
                )))
            }
        }
    }

    /// The login with this id, shown and typed as the list has it now.
    pub(super) fn who<'a>(&'a self, agent: Agent<'a>, accounts: &Accounts, id: &str) -> Who<'a> {
        let name = accounts.name_of(id).unwrap_or(id).to_owned();
        let typed = shell_word(&name.to_lowercase());
        let twice = is_main(id)
            || self.known(&name).is_some()
            || self.all().any(|other| {
                other.id() != agent.id() && accounts.of(other.id()).any(|a| same(&a.name, &name))
            });
        let words = if twice {
            format!("{} {typed}", agent.id())
        } else {
            typed
        };
        Who {
            agent,
            id: id.to_owned(),
            name,
            words,
        }
    }

    /// "Claude Code (Work)", also for a removed account.
    pub(super) fn full_name(&self, accounts: &Accounts, id: &str) -> String {
        let provider = h7_accounts::backend_of(id).and_then(|b| self.known(b));
        let provider = provider.map_or("another provider", |m| &m.backend.name);
        let removed = accounts.get(id).is_some_and(|a| a.removed);
        format!(
            "{provider} ({}{})",
            accounts.name_of(id).unwrap_or(id),
            if removed { ", removed" } else { "" }
        )
    }

    /// The login meant by `[<provider>] <name>`. A name alone must mean one
    /// login only.
    pub(super) fn find(
        &self,
        accounts: &Accounts,
        words: &[String],
    ) -> Result<Who<'_>, ServerError> {
        let found = |agent: Agent<'_>, name: &str| accounts.find(agent.id(), agent.name(), name);
        let name = match words {
            [provider, name] => {
                let agent = self.agent(provider)?;
                let id = found(agent, name)?;
                return Ok(self.who(agent, accounts, &id));
            }
            [name] => name,
            _ => return Err(ServerError::Usage("name one account".into())),
        };
        if self.known(name).is_some() {
            return Err(ServerError::Usage(format!(
                "{name} is a provider: name the account after it, such as {name} main"
            )));
        }
        let mut hits: Vec<Who<'_>> = self
            .all()
            .filter(|agent| {
                // Main is meant where there is something to tell it from.
                !same(name, h7_accounts::MAIN) || accounts.of(agent.id()).next().is_some()
            })
            .filter_map(|agent| Some((agent, found(agent, name).ok()?)))
            .map(|(agent, id)| self.who(agent, accounts, &id))
            .collect();
        match hits.len() {
            1 => Ok(hits.remove(0)),
            0 if same(name, h7_accounts::MAIN) => Err(ServerError::Usage(
                "name the provider too, such as claude main".into(),
            )),
            0 => {
                let names: Vec<&str> = self.all().map(|a| a.name()).collect();
                let all = self.all().flat_map(|a| accounts.of(a.id()));
                Err(AccountsError::Unknown {
                    provider: names.join(" or "),
                    text: name.trim().to_owned(),
                    have: std::iter::once(h7_accounts::MAIN.to_owned())
                        .chain(all.map(|a| a.name.clone()))
                        .collect(),
                }
                .into())
            }
            _ => {
                let typed: Vec<&str> = hits.iter().map(|w| w.words.as_str()).collect();
                Err(ServerError::Usage(format!(
                    "more than one login is called that: {}",
                    typed.join(", ")
                )))
            }
        }
    }
}
