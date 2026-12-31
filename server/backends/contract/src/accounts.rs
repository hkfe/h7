//! Several logins of one backend: the optional `[accounts]` table of
//! `backend.toml`, and the one place that works out the environment of a
//! backend's process. Pure: it reads no environment and no folder itself.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Component, Path};

use serde::Deserialize;

use crate::manifest::{BackendKind, BackendManifest, ManifestError};

/// Variables to set (`Some`) or remove (`None`) in a process that otherwise
/// inherits the server's environment.
pub type EnvChanges = BTreeMap<String, Option<String>>;

/// Stands for the account's folder at the start of a `set_env` value.
const FOLDER: &str = "<folder>";

/// How a backend keeps several logins apart: one folder each. A backend
/// without this table has only its main login.
///
/// The variables are about added accounts only; the main login runs with
/// the environment the server has.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Accounts {
    /// The variable that names the login folder.
    pub folder_env: String,
    /// The program's arguments that sign in, sign out and say who is
    /// signed in.
    pub login: Vec<String>,
    pub logout: Vec<String>,
    pub status: Vec<String>,
    /// Files in the login folder that hold the login itself.
    pub login_files: Vec<String>,
    /// More variables an account gets: [`FOLDER`], or a path below it.
    #[serde(default)]
    pub set_env: BTreeMap<String, String>,
    /// Variables an account must not inherit, because they pick another
    /// login, provider or model. A `*` stands for any text.
    #[serde(default)]
    pub clear_env: Vec<String>,
    /// Names `clear_env` covers that an account inherits all the same.
    #[serde(default)]
    pub keep_env: Vec<String>,
    /// The folder in the user's home that holds the main login when
    /// `folder_env` is not set.
    #[serde(default)]
    pub default_folder: Option<String>,
    /// Where the main login has what `set_env` moves, while those variables
    /// are not set: paths with `/` in the user's home, by variable.
    #[serde(default)]
    pub default_env: BTreeMap<String, String>,
    /// Arguments of `login` that H7 does not pass on: they keep a login
    /// outside the account's folder.
    #[serde(default)]
    pub refused_login: Vec<String>,
    /// What a new account's folder lacks, for the person who adds one.
    #[serde(default)]
    pub new_folder: Option<String>,
    /// The person's own notes for the program, which a new account can
    /// share with the main login.
    #[serde(default)]
    pub notes: Option<Notes>,
    /// Variables an account's process gets when a person chose its model:
    /// with them the program reports a model the account lacks, where it
    /// would quietly answer with another one.
    #[serde(default)]
    pub model_env: BTreeMap<String, String>,
    /// The program's settings files, in which somebody else's key can take
    /// the place of the account's login.
    #[serde(default)]
    pub settings: Option<Settings>,
}

/// Settings files that can make somebody else pay for an account's requests.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// In a project's folder and those above it, up to the repository's:
    /// paths with `/`, to a `.json` or `.toml` file.
    pub project: Vec<String>,
    /// In the login folder.
    pub folder: Vec<String>,
    /// Settings that name a key, a provider or an address. Found at any
    /// depth.
    pub keys: Vec<String>,
    /// A table of variables for the program. Those that `clear_env` keeps
    /// from an account count, and no others.
    #[serde(default)]
    pub env: Option<String>,
    /// Names in that table that `clear_env` covers and that change neither
    /// the login nor the address. A `*` stands for any text.
    #[serde(default)]
    pub harmless_env: Vec<String>,
}

/// A notes file in the login folder that can include another one.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Notes {
    pub file: String,
    /// What stands before a path to include that file.
    pub include: String,
}

/// What [`BackendManifest::account_env`] worked out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountEnv {
    pub env: EnvChanges,
    /// The variables the account goes without, by name, sorted. Never
    /// their values: one may be a key.
    pub left_out: Vec<String>,
}

/// Why an account's environment cannot be made. No message names the
/// folder: these may reach clients that must not see it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AccountEnvError {
    #[error("{0} has one login here; it takes no added accounts")]
    NoAccounts(String),
    /// An empty or relative folder could make the program use the main
    /// login, or a folder of the project it works in.
    #[error("the account's folder is not an absolute path")]
    NotAbsolute,
    #[error("the account's folder has a name that is not Unicode text")]
    NotText,
}

impl Accounts {
    /// Whether H7 decides about `name` for an account: it sets the variable
    /// or keeps it out. Nothing else may set it, a vault secret included.
    pub fn governs(&self, name: &str) -> bool {
        self.sets(name) || self.clears(name)
    }

    /// The first of `args` that H7 does not pass to the login.
    pub fn refused<'a>(&self, args: &'a [String]) -> Option<&'a str> {
        args.iter()
            .map(|arg| arg.split_once('=').map_or(arg.as_str(), |(name, _)| name))
            .find(|name| self.refused_login.iter().any(|r| r == name))
    }

    /// Whether the variable `name`, set by a settings file, can make requests
    /// go to another login or address than the account's.
    pub fn diverts(&self, name: &str) -> bool {
        let upper = name.to_ascii_uppercase();
        let harmless = self.settings.iter().flat_map(|s| &s.harmless_env);
        self.governs(name) && !harmless.into_iter().any(|p| matches(p, &upper))
    }

    fn sets(&self, name: &str) -> bool {
        std::iter::once(&self.folder_env)
            .chain(self.set_env.keys())
            .any(|set| set.eq_ignore_ascii_case(name))
    }

    /// Case is ignored on every system: Windows does, and elsewhere a
    /// variable that differs only in case is nothing these programs read.
    fn clears(&self, name: &str) -> bool {
        let upper = name.to_ascii_uppercase();
        self.clear_env.iter().any(|p| matches(p, &upper)) && !self.keep_env.contains(&upper)
    }

    pub(crate) fn check(&self, manifest: &BackendManifest) -> Result<(), ManifestError> {
        let bad = |why: String| Err(ManifestError::BadAccounts { why });
        if manifest.backend.kind != BackendKind::Cli || manifest.install.is_none() {
            return bad("only a cli backend with an [install] table has accounts".to_owned());
        }
        for (field, args) in [
            ("login", &self.login),
            ("logout", &self.logout),
            ("status", &self.status),
        ] {
            if args.is_empty() || args.iter().any(|arg| arg.trim().is_empty()) {
                return bad(format!("{field} must list the program's arguments"));
            }
        }
        if self.login_files.is_empty() {
            return bad("login_files must name the files that hold the login".to_owned());
        }
        if let Some(file) = self.login_files.iter().find(|file| !is_file_name(file)) {
            return bad(format!("login file {file:?} is not a plain file name"));
        }
        if self
            .default_folder
            .as_deref()
            .is_some_and(|f| !is_file_name(f))
        {
            return bad("default_folder must name a folder in the user's home".to_owned());
        }
        for (name, folder) in &self.default_env {
            if !self.set_env.contains_key(name) || !folder.split('/').all(is_file_name) {
                return bad(format!(
                    "default_env {name} must be in set_env and name a folder in the user's home"
                ));
            }
        }
        if let Some(notes) = &self.notes
            && !is_file_name(&notes.file)
        {
            return bad(format!("notes {:?} is not a plain file name", notes.file));
        }
        let names = std::iter::once(&self.folder_env)
            .chain(self.set_env.keys())
            .chain(self.model_env.keys())
            .chain(&self.keep_env);
        for name in names {
            if !is_env_name(name) {
                return bad(format!("{name:?} is not {ENV_NAME}"));
            }
        }
        if self.set_env.contains_key(&self.folder_env) {
            return bad(format!("{} is folder_env already", self.folder_env));
        }
        for (name, value) in &self.set_env {
            if below(value).is_none() {
                return bad(format!("{name} must be {FOLDER} or a path below it"));
            }
        }
        if let Some(settings) = &self.settings {
            for file in settings.project.iter().chain(&settings.folder) {
                let read = file.ends_with(".json") || file.ends_with(".toml");
                if !read || !file.split('/').all(is_file_name) {
                    return bad(format!(
                        "settings {file:?} is not the path of a .json or .toml file"
                    ));
                }
            }
        }
        let harmless = self.settings.iter().flat_map(|s| &s.harmless_env);
        for pattern in self.clear_env.iter().chain(harmless) {
            // Text before the `*`: a bare one would clear PATH as well.
            let (prefix, suffix) = pattern.split_once('*').unwrap_or((pattern, ""));
            let rest = suffix.chars().all(is_env_char);
            if !is_env_name(prefix) || !rest {
                return bad(format!(
                    "clear_env or harmless_env: {pattern:?} is not {ENV_NAME}, or a start of one with one * after it"
                ));
            }
        }
        // A kept name nothing clears is most likely a typing error.
        let idle = |name: &&String| {
            self.sets(name) || !self.clear_env.iter().any(|p| matches(p, name.as_str()))
        };
        if let Some(name) = self.keep_env.iter().find(idle) {
            return bad(format!("keep_env {name} is not cleared, or is set"));
        }
        Ok(())
    }
}

impl BackendManifest {
    /// The environment of a process on the main login: `own` as it is, less
    /// what a running copy of the program told its children
    /// (`install.nested_env`). An H7 started from inside that program has
    /// those variables, and with them a new copy acts as part of the old
    /// session.
    pub fn without_nested(&self, own: &EnvChanges) -> EnvChanges {
        let nested = self.install.iter().flat_map(|i| &i.nested_env);
        let mut env = own.clone();
        for name in nested {
            // Windows names ignore case, and there may be two spellings.
            env.retain(|key, _| !key.eq_ignore_ascii_case(name));
            env.insert(name.clone(), None);
        }
        env
    }

    /// The environment of a process on the added account that lives in
    /// `folder`. Every program H7 starts for an account gets it: sessions,
    /// helper calls, login, logout and status. Otherwise a status could
    /// describe a key in the shell instead of the account.
    ///
    /// `inherited` are the names in the environment the process inherits,
    /// `own` is what this start sets or removes besides. A name that is not
    /// Unicode is skipped: no variable a program documents is written so.
    pub fn account_env<N: AsRef<OsStr>>(
        &self,
        folder: &Path,
        inherited: impl IntoIterator<Item = N>,
        own: &EnvChanges,
    ) -> Result<AccountEnv, AccountEnvError> {
        let accounts = self
            .accounts
            .as_ref()
            .ok_or_else(|| AccountEnvError::NoAccounts(self.backend.name.clone()))?;
        if !folder.is_absolute() {
            return Err(AccountEnvError::NotAbsolute);
        }
        let folder = folder.to_str().ok_or(AccountEnvError::NotText)?;
        let mut left_out = BTreeSet::new();
        let mut env = self.without_nested(own);
        env.retain(|name, value| {
            if value.is_some() && accounts.clears(name) && !accounts.sets(name) {
                left_out.insert(name.clone());
            }
            !accounts.governs(name)
        });
        for name in inherited {
            let Some(name) = name.as_ref().to_str() else {
                continue;
            };
            // A variable that is set as well must not be removed too: under
            // another spelling, the removal could win on Windows.
            if accounts.clears(name) && !accounts.sets(name) {
                env.insert(name.to_owned(), None);
                left_out.insert(name.to_owned());
            }
        }
        // Byte for byte: a program may tie its login to the spelling.
        env.insert(accounts.folder_env.clone(), Some(folder.to_owned()));
        for (name, value) in &accounts.set_env {
            let mut path = std::path::PathBuf::from(folder);
            path.extend(below(value).into_iter().flatten());
            // Joined from two texts, so it is text.
            env.insert(name.clone(), Some(path.to_string_lossy().into_owned()));
        }
        Ok(AccountEnv {
            env,
            left_out: left_out.into_iter().collect(),
        })
    }
}

const ENV_NAME: &str = "a variable name in capitals, digits and underscores";

fn is_env_char(c: char) -> bool {
    c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'
}

pub(crate) fn is_env_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_uppercase()) && name.chars().all(is_env_char)
}

/// `name` against a `clear_env` pattern: at most one `*`.
fn matches(pattern: &str, name: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == name,
        Some((prefix, suffix)) => name
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.ends_with(suffix)),
    }
}

fn is_file_name(text: &str) -> bool {
    let mut parts = Path::new(text).components();
    let one = matches!(parts.next(), Some(Component::Normal(name)) if name == OsStr::new(text));
    one && parts.next().is_none() && !text.contains(['/', '\\', ':'])
}

/// The folder names after [`FOLDER`] in a `set_env` value; none for the
/// folder itself. `None` for a value that could lead elsewhere.
fn below(value: &str) -> Option<Vec<&str>> {
    let rest = value.strip_prefix(FOLDER)?;
    if rest.is_empty() {
        return Some(Vec::new());
    }
    let parts: Vec<&str> = rest.strip_prefix('/')?.split('/').collect();
    parts.iter().all(|part| is_file_name(part)).then_some(parts)
}
