//! Signing in: the provider's own program with the terminal, its own status
//! command after it, and the user's answer. Only the answer makes an
//! account ready.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use h7_accounts::{Accounts, AccountsError, Around, NewAccount, check_name};
use h7_backend_contract::EnvChanges;
use h7_backend_runtime::launch::detect;
use h7_backend_runtime::login::{Billing, SignedIn, Status, StatusError, ask_status, run_attached};
use h7_errors::H7Error;
use h7_svc_accounts::{ASK_LIMIT, EVERY, State};

use super::App;
use super::terminal;
use super::who::{Agent, Who};
use crate::error::ServerError;

/// How long the provider's program has to print its version, and to say who
/// is signed in.
const VERSION_LIMIT: Duration = Duration::from_secs(10);
const STATUS_LIMIT: Duration = Duration::from_secs(5);

/// How long the server has to say whether it can read a new login.
const SERVER_LIMIT: Duration = EVERY.saturating_add(ASK_LIMIT);

/// Held while a provider's login runs: one of them uses a fixed port.
const LOCK: &str = "accounts-login.lock";

/// What `h7 account add` was asked for.
pub(super) struct New<'a> {
    pub(super) provider: &'a str,
    /// None: to be asked for.
    pub(super) name: Option<&'a str>,
    pub(super) folder: Option<&'a Path>,
    pub(super) login: &'a [String],
}

/// Where and with what a login's programs run.
pub(super) struct Place {
    pub(super) env: EnvChanges,
    pub(super) cwd: PathBuf,
    /// The variables of this shell they do not get. Names only.
    pub(super) left_out: Vec<String>,
}

/// How a run of the provider's login ended.
enum After {
    /// Nobody is signed in there, or H7 could not find out.
    No,
    /// The program says somebody is, or something H7 cannot read: the user
    /// must say.
    Ask,
}

impl App {
    /// The one environment for everything that runs on a login.
    pub(super) fn place(&self, who: &Who, accounts: &Accounts) -> Result<Place, ServerError> {
        if who.is_main() {
            return self.main_place(&who.agent, accounts);
        }
        // Never in a folder that is not this account's.
        let folder = accounts.with_folder(&who.id)?.folder.clone();
        place_in(&who.agent, folder)
    }

    /// Main's recorded folder; without a record, what this shell has.
    fn main_place(&self, agent: &Agent, accounts: &Accounts) -> Result<Place, ServerError> {
        let mut env = agent.manifest.without_nested(&EnvChanges::new());
        let usual = agent.usual_folder();
        match accounts.main_folder(agent.id()) {
            Some(folder) => {
                accounts.check_main(agent.id(), Some(folder.as_ref()), usual.as_deref())?;
                let value = Some(folder.to_owned()).filter(|f| !f.is_empty());
                env.insert(agent.table.folder_env.clone(), value);
            }
            None => {
                let here = agent.folder_here();
                accounts.check_main(agent.id(), here.as_deref(), usual.as_deref())?;
            }
        }
        Ok(Place {
            env,
            // Not the shell's folder: a project's settings can hold a key.
            // Before the first start there is no home yet.
            cwd: (self.home.ancestors().find(|p| p.is_dir()))
                .unwrap_or(&self.home)
                .to_owned(),
            left_out: Vec::new(),
        })
    }

    pub(super) fn ask(&self, agent: &Agent, place: &Place) -> Result<Status, StatusError> {
        self.terminal.asking(ask_status(
            agent.install,
            agent.table,
            &place.env,
            &place.cwd,
            STATUS_LIMIT,
        ))
    }

    /// The program is there and new enough to keep logins apart. Before
    /// anything is made or changed.
    fn check_program(&self, agent: &Agent) -> Result<(), ServerError> {
        let env = agent.manifest.without_nested(&EnvChanges::new());
        let program = Path::new(&agent.install.program);
        self.terminal
            .asking(detect(program, agent.install, &env, VERSION_LIMIT))
            .map_err(|e| ServerError::Coded(H7Error::from(e)))?;
        Ok(())
    }

    pub(super) fn check_arguments(agent: &Agent, login: &[String]) -> Result<(), ServerError> {
        match agent.table.refused(login) {
            None => Ok(()),
            Some(arg) => Err(ServerError::Usage(format!(
                "H7 does not pass {arg} to {}'s login: that login would not stay in the \
                 account's folder, and could sign you out of Main",
                agent.name()
            ))),
        }
    }

    pub(super) fn add(&self, new: &New) -> Result<(), ServerError> {
        let agent = self.agents.agent(new.provider)?;
        App::check_arguments(&agent, new.login)?;
        std::fs::create_dir_all(&self.home)
            .map_err(|e| ServerError::start("the home folder", e))?;
        self.check_program(&agent)?;
        let (workspaces, defaults) = self.around(new.folder.is_some())?;
        let main = agent.folder_here();
        let name = match new.name {
            Some(name) => name.to_owned(),
            None => self.ask_name(&agent)?,
        };
        let account = self.file.add(&NewAccount {
            backend: agent.id(),
            name: &name,
            folder: new.folder,
            main: main.as_deref(),
            around: Around {
                workspaces: &workspaces,
                defaults: &defaults,
            },
        })?;
        let accounts = self.read()?;
        let who = self.agents.who(agent, &accounts, account.id.as_str());
        self.terminal.parting(Some(unsigned(&who)));
        let (provider, name) = (agent.name(), &who.name);
        println!(
            "H7 saved the name \"{name}\" and a folder for it:\n  {}\n\
             {provider} does the login itself. H7 does not see your password or token.\n\
             Use only accounts that are yours.\n",
            account.folder.display()
        );
        if let Some(lacks) = &agent.table.new_folder {
            println!("{}", lacks.trim());
        }
        self.offer_notes(&agent, &accounts, &account.folder);
        self.sign_in(&who, new.login, "Is this the account you want as")
    }

    /// Asks until there is a name the account can have.
    fn ask_name(&self, agent: &Agent) -> Result<String, ServerError> {
        let question = format!("A name for the new {} account, such as Work:", agent.name());
        loop {
            let Some(name) = terminal::line(&question) else {
                return Err(ServerError::Usage(
                    "an account needs a name: h7 account add <provider> <name>".into(),
                ));
            };
            match self.free_name(agent, &name) {
                Ok(name) => return Ok(name),
                Err(ServerError::Account(e @ AccountsError::BadName { .. })) => println!("{e}"),
                Err(e) => return Err(e),
            }
        }
    }

    /// `name` as a new account of `agent` can have it.
    pub(super) fn free_name(&self, agent: &Agent, name: &str) -> Result<String, ServerError> {
        let name = check_name(agent.id(), name)?;
        if self.read()?.find(agent.id(), agent.name(), name).is_ok() {
            return Err(ServerError::Account(AccountsError::BadName {
                name: name.to_owned(),
                why: "another account has it".to_owned(),
            }));
        }
        Ok(name.to_owned())
    }

    /// Lets the new account read the notes file of the main login. Nothing
    /// else is shared: a settings file can hold keys.
    fn offer_notes(&self, agent: &Agent, accounts: &Accounts, folder: &Path) {
        let Some(notes) = &agent.table.notes else {
            return;
        };
        let mine = folder.join(&notes.file);
        let main = match (
            accounts.main_folder(agent.id()),
            &agent.table.default_folder,
        ) {
            (Some(folder), _) if !folder.is_empty() => folder.to_owned(),
            (_, Some(folder)) => format!("~/{folder}"),
            _ => return,
        };
        // A space would end the path. A file that is there stays as it is.
        if main.contains(char::is_whitespace) || mine.symlink_metadata().is_ok() {
            return;
        }
        let question = format!("Use your usual {} there too?", notes.file);
        if !self.terminal.yes(&question, true) {
            return;
        }
        let text = format!("{}{main}/{}\n", notes.include, notes.file);
        let written = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&mine)
            .and_then(|mut file| file.write_all(text.as_bytes()));
        if let Err(e) = written {
            println!("H7 could not write {}: {e}", mine.display());
        }
    }

    /// The folders a chosen login folder must stay out of.
    pub(super) fn around(&self, chosen: bool) -> Result<(Vec<PathBuf>, Vec<PathBuf>), ServerError> {
        if !chosen {
            return Ok(Default::default());
        }
        // Only the folders are read, so whose node it is does not matter.
        let book = h7_svc_workspace::WorkspaceBook::open(&self.home, "o", "n")
            .map_err(|e| ServerError::start("the list of workspaces", e))?;
        let workspaces = book.entries().into_iter().map(|(_, root)| root).collect();
        let defaults = self.agents.all().flat_map(|a| a.main_folders()).collect();
        Ok((workspaces, defaults))
    }

    pub(super) fn login(
        &self,
        who: &[String],
        print: bool,
        login: &[String],
    ) -> Result<(), ServerError> {
        let accounts = self.read()?;
        let who = self.agents.find(&accounts, who)?;
        App::check_arguments(&who.agent, login)?;
        if print {
            return self.print_login(&who, &accounts, login);
        }
        if who.is_main() {
            return self.login_main(&who, &accounts, login);
        }
        // Before the account stops being ready.
        accounts.with_folder(&who.id)?;
        self.check_program(&who.agent)?;
        self.sign_in_again(&who, &accounts, login)
    }

    fn sign_in_again(
        &self,
        who: &Who,
        accounts: &Accounts,
        login: &[String],
    ) -> Result<(), ServerError> {
        if accounts.get(&who.id).is_some_and(|a| !a.unsure) {
            return self.sign_in(who, login, SAME);
        }
        if accounts.get(&who.id).is_some_and(|a| a.confirmed) {
            println!(
                "The last login on {} was not confirmed. Its chats and what you agreed to\n\
                 belong to the account you confirmed before that.",
                who.name
            );
            return self.sign_in(who, login, CONFIRMED);
        }
        // Nobody was ever confirmed there.
        println!(
            "If {0} was in use before, sign in with the same account again. If you say yes to\n\
             another one, each thread on {0} starts a new chat with your next message there,\n\
             which also sends the conversation so far to that account.",
            who.name
        );
        self.sign_in(who, login, "Is this the account you want as")
    }

    /// Runs the login of an added account. `question` is [`SAME`],
    /// [`CONFIRMED`], or the start of one that ends in the name.
    fn sign_in(&self, who: &Who, login: &[String], question: &str) -> Result<(), ServerError> {
        let accounts = self.read()?;
        accounts.with_folder(&who.id)?;
        let lock = self.login_lock()?;
        // Another terminal may have changed the list while this one waited.
        // The folder stays the account's while the lock is held.
        let accounts = self.read()?;
        accounts.with_folder(&who.id)?.check_writable()?;
        let place = self.place(who, &accounts)?;
        let main = self.agents.who(who.agent, &accounts, who.agent.id());
        let main_before = self.signed_in(&main, &accounts);
        // From here on nothing runs on the account until the answer.
        let count = self.file.update(|a| a.begin_login(&who.id))?;
        self.terminal.parting(Some(unsigned(who)));
        let after = self.run_login(who, &place, login);
        // The login may have written to a place both share.
        if main_before == SignedIn::Yes {
            self.say_main_lost(&main, &accounts);
        }
        drop(lock);
        let same = question == SAME;
        let mut known = same || question == CONFIRMED;
        if matches!(after, After::No) {
            println!("{}", unsigned(who));
            if same {
                self.file.update(|a| a.no_login(&who.id, count))?;
            }
            return Err(ServerError::Said);
        }
        self.terminal.parting(Some(not_ready(who)));
        let new = |start: &str| self.terminal.yes(&format!("{start} {}?", who.name), false);
        let mut yes = if known {
            self.terminal.yes(question, false)
        } else {
            new(question)
        };
        if !yes && question == CONFIRMED {
            println!(
                "Then each thread on {0} starts a new chat with your next message there, which\n\
                 also sends the conversation so far to this account.",
                who.name
            );
            known = false;
            yes = new("Use this account from now on as");
        }
        if !yes {
            if same {
                println!(
                    "Then {} must not go on: its chats and what you agreed to belong to the \
                     other account.\nSign in with that one, or add this one under a new name.",
                    who.name
                );
            } else {
                println!("{}", not_ready(who));
            }
            return Err(ServerError::Said);
        }
        // Only [`SAME`] and [`CONFIRMED`] say it is the person from before.
        let forgot = self.file.update(|a| {
            a.end_login(&who.id, count)?;
            // With the first login nothing hangs on it yet.
            Ok(!known && count > 1 && a.forget_agreed(&who.id))
        })?;
        self.terminal.parting(None);
        if forgot {
            println!(
                "What you agreed to about {} was about the login before, so H7 forgot it and \
                 asks again.",
                who.name
            );
        }
        println!(
            "{} is ready. In a thread, type /account {}",
            who.name, who.words
        );
        self.ask_server(who);
        Ok(())
    }

    /// Asks the running server, if there is one, whether it sees the login
    /// too: the keychain can be open here and closed there.
    fn ask_server(&self, who: &Who) {
        if !h7_store::log::in_use(&self.home) || self.file.ask_server(&who.id).is_err() {
            return;
        }
        let until = Instant::now() + SERVER_LIMIT;
        while Instant::now() < until {
            std::thread::sleep(Duration::from_millis(100));
            let Some(word) = self.file.answered(&who.id) else {
                continue;
            };
            if word == State::SignedOut.word() {
                println!("This terminal has the login, but the H7 server cannot read it.");
                say_keychain();
            }
            return;
        }
        self.file.stop_asking();
    }

    /// Main has no "ready": the login is the user's own, and H7 only runs
    /// it in the folder it knows for Main.
    fn login_main(
        &self,
        who: &Who,
        accounts: &Accounts,
        login: &[String],
    ) -> Result<(), ServerError> {
        // Refused before it waits for another login.
        self.place(who, accounts)?;
        std::fs::create_dir_all(&self.home)
            .map_err(|e| ServerError::start("the home folder", e))?;
        self.check_program(&who.agent)?;
        let lock = self.login_lock()?;
        let place = self.place(who, &self.read()?)?;
        let after = self.run_login(who, &place, login);
        drop(lock);
        if matches!(after, After::No) {
            println!(
                "Main is not signed in. Try again: h7 account login {}",
                who.words
            );
            return Err(ServerError::Said);
        }
        let accounts = self.read()?;
        let mut agreed = accounts.agreed().iter();
        // With one login H7 goes on as if there were no accounts.
        let one = accounts.of(&who.id).next().is_none()
            && !agreed.any(|a| a.from == who.id || a.to == who.id);
        if one || self.terminal.yes(SAME, false) {
            return Ok(());
        }
        if self.file.update(|a| Ok(a.forget_agreed(&who.id)))? {
            println!(
                "What you agreed to about Main belonged to the other account, so H7 forgot it \
                 and asks again."
            );
        }
        println!(
            "Each thread on Main starts a new chat with your next message there, which also \
             sends the\nconversation so far to this login. If you do not want that, sign in \
             with the one before:\n  h7 account login {}",
            who.words
        );
        Ok(())
    }

    /// The provider's login with the terminal, then its own status.
    fn run_login(&self, who: &Who, place: &Place, login: &[String]) -> After {
        let agent = &who.agent;
        say_left_out(agent, place);
        println!(
            "\nNow sign in to {0}, on its own page in your browser. Your password goes only\n\
             there, not into this window.\n\
             Your browser may be signed in to another account. Check the name before you\n\
             approve.\n",
            agent.name()
        );
        let args = [agent.table.login.as_slice(), login].concat();
        let run = run_attached(agent.install, &args, &place.env, &place.cwd);
        let (ended, interrupted) = self.terminal.attached(run);
        println!();
        let went_well = match ended {
            Ok(status) => status.success() && !interrupted,
            Err(e) => {
                println!("{}", H7Error::from(e).render());
                false
            }
        };
        let status = match self.ask(agent, place) {
            Ok(status) => status,
            Err(e) => {
                println!("{}", H7Error::from(e).render());
                return After::No;
            }
        };
        match status.person() {
            Some(person) => println!("Signed in as {person}"),
            None => say_status(agent, &status),
        }
        match status.signed_in {
            SignedIn::Yes => {
                if status.billing == Billing::PerToken {
                    println!("{} is billed per token.", who.name);
                }
                After::Ask
            }
            SignedIn::Unknown if went_well => {
                println!("H7 cannot tell from this whether you are signed in.");
                After::Ask
            }
            SignedIn::No => {
                say_keychain();
                After::No
            }
            SignedIn::Unknown => After::No,
        }
    }

    fn signed_in(&self, who: &Who, accounts: &Accounts) -> SignedIn {
        let Ok(place) = self.place(who, accounts) else {
            return SignedIn::Unknown;
        };
        self.ask(&who.agent, &place)
            .map_or(SignedIn::Unknown, |s| s.signed_in)
    }

    /// Says so when Main, which was signed in, no longer is.
    fn say_main_lost(&self, main: &Who, accounts: &Accounts) {
        if self.signed_in(main, accounts) == SignedIn::No {
            println!(
                "Main of {} was signed in before and is signed out now. Sign in again: \
                 h7 account login {}",
                main.agent.name(),
                main.words
            );
        }
    }

    /// Waits while another terminal signs in.
    pub(super) fn login_lock(&self) -> Result<File, ServerError> {
        let failed = |e: io::Error| ServerError::Account(AccountsError::NotSaved(e));
        let mut options = OpenOptions::new();
        options.create(true).truncate(false).write(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file = options.open(self.home.join(LOCK)).map_err(failed)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                println!("Another login is running. Waiting for it to end.");
                file.lock().map_err(failed)?;
            }
            Err(TryLockError::Error(e)) => return Err(failed(e)),
        }
        Ok(file)
    }

    /// Signs out of `who`, whose place was worked out while it still had an
    /// entry.
    pub(super) fn sign_out(&self, who: &Who, place: &Place) -> bool {
        let agent = &who.agent;
        let main_and_list = self.read().ok().map(|accounts| {
            let main = self.agents.who(*agent, &accounts, agent.id());
            let before = self.signed_in(&main, &accounts);
            (main, accounts, before)
        });
        let run = run_attached(agent.install, &agent.table.logout, &place.env, &place.cwd);
        let (ended, interrupted) = self.terminal.attached(run);
        let why = match ended {
            Ok(status) if status.success() && !interrupted => None,
            Ok(_) => Some(format!("{} did not finish", agent.name())),
            Err(e) => Some(H7Error::from(e).render()),
        };
        if let Some((main, accounts, SignedIn::Yes)) = &main_and_list {
            self.say_main_lost(main, accounts);
        }
        if let Some(why) = &why {
            println!("H7 could not sign out of {}: {why}", who.name);
        }
        why.is_none()
    }
}

const SAME: &str = "Is this the same account as before?";

/// The same after a login that was not confirmed: "before" could mean that one.
const CONFIRMED: &str = "Is this the account you confirmed?";

/// The environment of an added account in `folder`.
pub(super) fn place_in(agent: &Agent, folder: PathBuf) -> Result<Place, ServerError> {
    let names = std::env::vars_os().map(|(name, _)| name);
    let made = agent
        .manifest
        .account_env(&folder, names, &EnvChanges::new())
        .map_err(|e| AccountsError::BadFolder {
            folder: folder.clone(),
            why: e.to_string(),
        })?;
    Ok(Place {
        env: made.env,
        cwd: folder,
        left_out: made.left_out,
    })
}

pub(super) fn say_left_out(agent: &Agent, place: &Place) {
    if !place.left_out.is_empty() {
        println!(
            "{} runs without these variables of this shell: {}",
            agent.name(),
            place.left_out.join(", ")
        );
    }
}

/// What the status command printed, for this terminal only.
pub(super) fn say_status(agent: &Agent, status: &Status) {
    println!("{} says:", agent.name());
    for line in status.text.lines() {
        let line: String = line.chars().filter(|c| !c.is_control()).collect();
        println!("  {line}");
    }
    if status.text.is_empty() {
        println!("  (nothing)");
    }
}

/// A login that is there can look missing on macOS.
pub(super) fn say_keychain() {
    if cfg!(target_os = "macos") {
        println!("Over ssh the macOS Keychain can be locked: a login in it then looks signed out.");
    }
}

fn unsigned(who: &Who) -> String {
    format!(
        "{} is saved but not signed in. Try again: h7 account login {}",
        who.name, who.words
    )
}

fn not_ready(who: &Who) -> String {
    format!(
        "{} is not ready. Sign in again: h7 account login {}",
        who.name, who.words
    )
}
