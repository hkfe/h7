//! The commands that only look: the list, the status and what a login
//! would run.

use std::path::PathBuf;

use h7_accounts::{Accounts, AccountsError, FOLDERS, Gone, check_name};
use h7_backend_runtime::login::{Billing, SignedIn};
use h7_errors::H7Error;

use super::App;
use super::login::{New, Place, place_in, say_keychain, say_left_out, say_status};
use super::who::{Agent, Who};
use crate::error::ServerError;

impl App {
    /// The logins of a provider, or of all: Main first.
    fn logins<'a>(&'a self, agent: Agent<'a>, accounts: &'a Accounts) -> Vec<Who<'a>> {
        let added = accounts.of(agent.id()).map(|a| a.id.as_str());
        std::iter::once(agent.id())
            .chain(added)
            .map(|id| self.agents.who(agent, accounts, id))
            .collect()
    }

    fn agents_for(&self, provider: Option<&str>) -> Result<Vec<Agent<'_>>, ServerError> {
        match provider {
            Some(word) => Ok(vec![self.agents.agent(word)?]),
            None => Ok(self.agents.all().collect()),
        }
    }

    /// One block per provider; `state` gives a login's state and what to
    /// type about it.
    fn table(
        &self,
        provider: Option<&str>,
        alone: bool,
        state: impl Fn(&Who, &Accounts) -> (String, String),
    ) -> Result<(), ServerError> {
        let accounts = self.read()?;
        for (n, agent) in self.agents_for(provider)?.into_iter().enumerate() {
            if n > 0 {
                println!();
            }
            println!("{}", agent.name());
            let logins = self.logins(agent, &accounts);
            let several = logins.len() > 1;
            if several || !alone {
                let width = logins.iter().map(|w| w.name.chars().count()).max();
                let default = accounts.default_for(agent.id());
                for who in &logins {
                    let (state, note) = state(who, &accounts);
                    let new = if several && who.id == default {
                        "new threads"
                    } else {
                        ""
                    };
                    let name = &who.name;
                    let width = width.unwrap_or_default();
                    let line = format!("  {name:<width$}  {state:<28}  {new:<11}  {note}");
                    println!("{}", line.trim_end());
                }
            }
            if !several {
                println!(
                    "  {} has one login here. Add another: h7 account add {} <name>",
                    agent.name(),
                    agent.id()
                );
            }
        }
        Ok(())
    }

    /// From H7's own list; it starts no program.
    pub(super) fn list(&self, provider: Option<&str>) -> Result<(), ServerError> {
        self.table(provider, true, |who, accounts| {
            if who.is_main() {
                return ("your usual login".to_owned(), String::new());
            }
            match accounts.usable(&who.id) {
                Ok(_) => ("ready".to_owned(), String::new()),
                Err(e) => problem(who, &e),
            }
        })
    }

    pub(super) fn status(&self, who: &[String]) -> Result<(), ServerError> {
        match who {
            [] => return self.status_of_all(None),
            [word] if self.agents.agent(word).is_ok() => return self.status_of_all(Some(word)),
            _ => {}
        }
        let accounts = self.read()?;
        let who = self.agents.find(&accounts, who)?;
        let place = self.place(&who, &accounts)?;
        say_left_out(&who.agent, &place);
        let status = self
            .ask(&who.agent, &place)
            .map_err(|e| ServerError::Coded(H7Error::from(e)))?;
        say_status(&who.agent, &status);
        let sign_in = format!("Sign in: h7 account login {}", who.words);
        match status.signed_in {
            SignedIn::No => {
                say_keychain();
                println!("{} is signed out. {sign_in}", who.name);
            }
            SignedIn::Unknown => println!("H7 cannot tell from this whether it is signed in."),
            SignedIn::Yes => println!("{} has a saved login.", who.name),
        }
        if accounts.get(&who.id).is_some_and(|a| !a.ready) {
            println!("H7 does not use it yet: the login is not finished. {sign_in}");
        }
        Ok(())
    }

    fn status_of_all(&self, provider: Option<&str>) -> Result<(), ServerError> {
        self.table(provider, false, |who, accounts| {
            let place = match self.place(who, accounts) {
                Ok(place) => place,
                Err(ServerError::Account(e)) => return problem(who, &e),
                Err(e) => return (e.to_string(), String::new()),
            };
            let status = match self.ask(&who.agent, &place) {
                Ok(status) => status,
                Err(e) => return (e.to_string(), String::new()),
            };
            let sign_in = format!("h7 account login {}", who.words);
            match (status.signed_in, status.billing) {
                (SignedIn::No, _) => ("signed out".to_owned(), sign_in),
                (SignedIn::Unknown, _) => (
                    "unclear".to_owned(),
                    format!("h7 account status {}", who.words),
                ),
                (SignedIn::Yes, _) if accounts.get(&who.id).is_some_and(|a| !a.ready) => {
                    ("not ready".to_owned(), sign_in)
                }
                (SignedIn::Yes, Billing::PerToken) => {
                    ("login saved, billed per token".to_owned(), String::new())
                }
                (SignedIn::Yes, _) => ("login saved".to_owned(), String::new()),
            }
        })
    }

    /// What `add` would run. Nothing is made: the folder's name shows that
    /// the id does not exist yet.
    pub(super) fn print_add(&self, new: &New) -> Result<(), ServerError> {
        let agent = self.agents.agent(new.provider)?;
        App::check_arguments(&agent, new.login)?;
        let name = check_name(agent.id(), new.name)?;
        if self.read()?.find(agent.id(), agent.name(), name).is_ok() {
            return Err(ServerError::Account(AccountsError::BadName {
                name: name.to_owned(),
                why: "another account has it".to_owned(),
            }));
        }
        let folder = match new.folder {
            Some(folder) => folder.to_owned(),
            None => self.home.join(FOLDERS).join(format!("{}.<id>", agent.id())),
        };
        print_commands(&agent, name, &place_in(&agent, folder)?, new.login);
        Ok(())
    }

    pub(super) fn print_login(
        &self,
        who: &Who,
        accounts: &Accounts,
        login: &[String],
    ) -> Result<(), ServerError> {
        let place = self.place(who, accounts)?;
        print_commands(&who.agent, &who.name, &place, login);
        Ok(())
    }

    /// What the user agreed to.
    pub(super) fn agreed(&self) -> Result<(), ServerError> {
        let accounts = self.read()?;
        if !accounts.paid_by().is_empty() {
            println!("You accepted that these settings may make somebody else pay:");
            for paid in accounts.paid_by() {
                let name = self.agents.full_name(&accounts, &paid.account);
                println!("  for {name}: {} in {}", paid.sets, paid.file);
            }
        }
        if accounts.agreed().is_empty() {
            println!("You have not agreed that a conversation may go to another account.");
            return Ok(());
        }
        println!("You agreed that conversations may go");
        for agreed in accounts.agreed() {
            let from = self.agents.full_name(&accounts, &agreed.from);
            let to = self.agents.full_name(&accounts, &agreed.to);
            println!("  from {from} to {to}");
        }
        println!("Take one back: h7 account agreed --forget <from> <to>");
        Ok(())
    }
}

/// The state of an account that cannot be used, and what to type.
fn problem(who: &Who, e: &AccountsError) -> (String, String) {
    match e {
        AccountsError::NotReady { .. } => (
            "not ready".to_owned(),
            format!("h7 account login {}", who.words),
        ),
        AccountsError::Missing {
            why: Gone::Unreadable(_),
            ..
        } => ("folder cannot be read".to_owned(), e.next_step()),
        AccountsError::Missing { .. } => (
            "folder missing".to_owned(),
            format!("h7 account folder {} <path>", who.words),
        ),
        AccountsError::MainChanged { .. } | AccountsError::MainIsAccount { .. } => {
            ("another login folder".to_owned(), e.next_step())
        }
        other => (other.to_string(), String::new()),
    }
}

fn print_commands(agent: &Agent, name: &str, place: &Place, login: &[String]) {
    println!("For {name}, in the folder");
    println!("  {}", place.cwd.display());
    println!("with these variables:");
    for (key, value) in &place.env {
        if let Some(value) = value {
            println!("  {key}={value}");
        }
    }
    // The names alone: a value may be a key.
    let unset: Vec<&str> = place
        .env
        .iter()
        .filter(|(key, value)| value.is_none() && std::env::var_os(key).is_some())
        .map(|(key, _)| key.as_str())
        .collect();
    if !unset.is_empty() {
        println!("and without: {}", unset.join(", "));
    }
    println!("H7 runs:");
    let program = PathBuf::from(&agent.install.program);
    for args in [
        [agent.table.login.as_slice(), login].concat(),
        agent.table.status.clone(),
    ] {
        let words: Vec<String> = args.iter().map(|a| h7_accounts::shell_word(a)).collect();
        println!("  {} {}", program.display(), words.join(" "));
    }
    println!("Nothing was run and nothing was changed.");
}
