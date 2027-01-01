//! The commands that change the list without a login: rename, default,
//! folder, main, agreed --forget and remove.

use std::ffi::OsString;
use std::path::Path;
use std::time::{Duration, Instant};

use h7_accounts::{Accounts, Agreed, Around, backend_of, is_main, name_key};

use super::App;
use super::threads::{OnLogin, on_login};
use super::who::Who;
use crate::error::ServerError;

/// How long a server has to stop the turns on a removed login. It looks at
/// the list every two seconds, and gives a process some time to end.
const TURNS_END: Duration = Duration::from_secs(15);
const LOOK: Duration = Duration::from_millis(200);

impl App {
    fn who(&self, words: &[String]) -> Result<(Accounts, Who<'_>), ServerError> {
        let accounts = self.read()?;
        let who = self.agents.find(&accounts, words)?;
        Ok((accounts, who))
    }

    pub(super) fn rename(&self, who: &[String], name: &str) -> Result<(), ServerError> {
        let (_, who) = self.who(who)?;
        let new = self.file.update(|a| {
            a.rename(&who.id, name)?;
            Ok(a.name_of(&who.id).unwrap_or(name).to_owned())
        })?;
        println!("{} is called {new} now.", who.name);
        Ok(())
    }

    pub(super) fn set_default(&self, who: &[String]) -> Result<(), ServerError> {
        let (accounts, who) = self.who(who)?;
        if !who.is_main() {
            // Every new thread would be refused.
            accounts.usable(&who.id)?;
        }
        self.file.update(|a| a.set_default(&who.id))?;
        println!(
            "New {} threads start on {}. Open threads stay where they are.",
            who.agent.name(),
            who.name
        );
        Ok(())
    }

    pub(super) fn folder(&self, who: &[String], folder: &Path) -> Result<(), ServerError> {
        let (_, who) = self.who(who)?;
        let (workspaces, defaults) = self.around(true)?;
        // Not under a login that is running in the old one.
        let lock = self.login_lock()?;
        let account = self.file.update(|a| {
            let around = Around {
                workspaces: &workspaces,
                defaults: &defaults,
            };
            a.set_folder(&who.id, folder, &around)?;
            a.with_folder(&who.id).cloned()
        })?;
        drop(lock);
        println!(
            "{} is in this folder now:\n  {}\nIt needs a new login: one that was copied must \
             not be used in two places.",
            who.name,
            account.folder.display()
        );
        account.check_writable()?;
        if self.terminal.yes("Sign in now?", true) {
            return self.login(std::slice::from_ref(&who.id), false, &[]);
        }
        println!("Sign in later: h7 account login {}", who.words);
        Ok(())
    }

    /// Takes the login folder this shell has for Main.
    pub(super) fn main(&self, provider: &str) -> Result<(), ServerError> {
        let agent = self.agents.agent(provider)?;
        let here: Option<OsString> = agent.folder_here().filter(|f| !f.is_empty());
        let usual = agent.usual_folder();
        // Refused before anything is asked.
        let accounts = self.read()?;
        let mut new = accounts.clone();
        new.accept_main(agent.id(), here.as_deref(), usual.as_deref())?;
        if accounts.main_login(agent.id()) != new.main_login(agent.id()) {
            let place = match &here {
                Some(folder) => folder.to_string_lossy().into_owned(),
                None => "its usual folder".to_owned(),
            };
            println!(
                "Main of {} would be the login in {place}.\nEach thread on Main then starts \
                 a new chat with your next message there, which also sends\nthe conversation \
                 so far to that login.",
                agent.name()
            );
            if !self.terminal.yes("Use it as Main?", false) {
                println!("Nothing changed.");
                return Err(ServerError::Said);
            }
        }
        let (changed, forgot) = self.file.update(|a| {
            let before = (
                a.main_folder(agent.id()).map(str::to_owned),
                a.agreed().len(),
            );
            a.accept_main(agent.id(), here.as_deref(), usual.as_deref())?;
            let changed = a.main_folder(agent.id()) != before.0.as_deref();
            Ok((changed, before.1 - a.agreed().len()))
        })?;
        let variable = &agent.table.folder_env;
        match &here {
            Some(folder) => println!(
                "Main of {} is the login in {} ({variable}).",
                agent.name(),
                folder.to_string_lossy()
            ),
            None => println!(
                "Main of {} is the login in its usual folder ({variable} is not set).",
                agent.name()
            ),
        }
        if forgot > 0 {
            println!("What you agreed to about the Main before is forgotten; H7 asks again.");
        }
        if changed {
            println!("Restart H7 from this shell to use it: h7 stop, then open H7 again.");
        } else {
            println!("Nothing changed.");
        }
        Ok(())
    }

    /// Takes back one agreement. The names may be of removed accounts, so
    /// they are looked up in what was agreed.
    pub(super) fn forget(&self, between: &[String]) -> Result<(), ServerError> {
        let accounts = self.read()?;
        let hits: Vec<&Agreed> = accounts
            .agreed()
            .iter()
            .filter(|a| {
                (1..between.len()).any(|n| {
                    let (from, to) = between.split_at(n);
                    self.means(&accounts, from, &a.from) && self.means(&accounts, to, &a.to)
                })
            })
            .collect();
        // "main work" is within one provider, where it can be.
        let providers = |a: &Agreed| {
            let of = |id: &str| backend_of(id).unwrap_or_default().to_owned();
            (of(&a.from), of(&a.to))
        };
        let within: Vec<&Agreed> = hits
            .iter()
            .copied()
            .filter(|a| {
                let (from, to) = providers(a);
                from == to
            })
            .collect();
        let hits = if within.is_empty() { hits } else { within };
        let Some(first) = hits.first() else {
            return Err(ServerError::Usage(
                "you agreed to nothing like that: h7 account agreed shows what there is".into(),
            ));
        };
        if hits.iter().any(|a| providers(a) != providers(first)) {
            return Err(ServerError::Usage(
                "you agreed to more than one like that: name the provider before each name".into(),
            ));
        }
        self.file.update(|a| {
            for agreed in &hits {
                a.disagree(&agreed.from, &agreed.to);
            }
            Ok(())
        })?;
        for agreed in hits {
            println!(
                "H7 asks again before a conversation goes from {} to {}.",
                self.agents.full_name(&accounts, &agreed.from),
                self.agents.full_name(&accounts, &agreed.to)
            );
        }
        Ok(())
    }

    /// Whether `[<provider>] <name>` can mean the login `id`.
    fn means(&self, accounts: &Accounts, words: &[String], id: &str) -> bool {
        let (provider, name) = match words {
            [name] => (None, name),
            [provider, name] => (Some(provider), name),
            _ => return false,
        };
        let there = provider.is_none_or(|word| {
            let agent = self.agents.agent(word);
            agent.is_ok_and(|a| backend_of(id) == Some(a.id()))
        });
        let name = name_key(name);
        there && (name == id || accounts.name_of(id).is_some_and(|n| name_key(n) == name))
    }

    pub(super) fn remove(&self, who: &[String]) -> Result<(), ServerError> {
        let (accounts, who) = self.who(who)?;
        let Some(account) = accounts.get(&who.id).filter(|_| !is_main(&who.id)) else {
            // The error that says Main cannot be removed.
            return Ok(self.file.update(|a| a.remove(&who.id))?);
        };
        let name = &who.name;
        let on = on_login(&self.home, &who.id);
        say_threads(name, on);
        // Without a server an open turn is one that a crash left behind.
        let running = on.turns > 0 && self.server_runs();
        if running {
            let (what, them) = match on.turns {
                1 => ("A turn is".to_owned(), "it"),
                n => (format!("{n} turns are"), "them"),
            };
            if !self
                .terminal
                .yes(&format!("{what} running on {name}. Stop {them}?"), false)
            {
                println!("{name} is not removed. Try again when nothing runs on it.");
                return Err(ServerError::Said);
            }
        }
        // Only in a folder that is still this account's.
        let place = self.place(&who, &accounts).ok();
        let sign_out = place.filter(|_| {
            self.terminal
                .yes(&format!("Also sign out of {name} on this computer?"), false)
        });
        // Removed first: a server ends what runs on the login, then it goes.
        let was_default = self.file.update(|a| {
            let was_default = a.default_for(who.agent.id()) == who.id;
            a.remove(&who.id)?;
            Ok(was_default)
        })?;
        if running && !self.turns_end(&who.id) {
            println!(
                "H7 could not see it end. To be sure, restart H7: h7 stop, then open H7 again."
            );
        }
        let signed_out = sign_out.is_none_or(|place| self.sign_out(&who, &place));
        println!(
            "{name} is removed. Its folder still holds its chats:\n  {}\n\
             Delete it yourself if you do not want them.",
            account.folder.display()
        );
        if was_default {
            println!(
                "From now on, new threads of {} start on Main.",
                who.agent.name()
            );
        }
        if signed_out {
            Ok(())
        } else {
            Err(ServerError::Said)
        }
    }

    /// Waits until the server has stopped what ran on the removed login `id`.
    fn turns_end(&self, id: &str) -> bool {
        let start = Instant::now();
        while on_login(&self.home, id).turns > 0 {
            if start.elapsed() > TURNS_END {
                return false;
            }
            self.terminal
                .asking(async { tokio::time::sleep(LOOK).await });
        }
        true
    }

    /// Whether this home's server answers on its pipe.
    fn server_runs(&self) -> bool {
        let pipe = crate::serve::default_endpoints(&self.home);
        let Some(pipe) = pipe.first() else {
            return false;
        };
        self.terminal.asking(crate::selftest::dial(pipe)).is_ok()
    }
}

fn say_threads(name: &str, on: OnLogin) {
    match on.threads {
        0 => {}
        1 => println!("1 thread is on {name}. It keeps its history. /account main moves it."),
        n => println!(
            "{n} threads are on {name}. They keep their history. /account main moves them."
        ),
    }
    match on.agents {
        0 => {}
        1 => println!("1 agent of another thread is on {name}. Start it again from its parent."),
        n => println!(
            "{n} agents of other threads are on {name}. Start them again from their parents."
        ),
    }
}
