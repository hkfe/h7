//! Settings files that can make somebody else pay for what runs on an added
//! account: a key, a provider or an address there outranks the login. Which
//! files and names these are is the backend's to say (`[accounts.settings]`
//! in its manifest). Only names are read out of a file, never a value.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use h7_accounts::{Account, PaidBy};
use h7_backend_contract::{Accounts, Settings};
use serde_json::Value;

/// Far more than a settings file has.
const MAX_BYTES: u64 = 1024 * 1024;

/// What `sets` is for a file that could not be read.
const UNREADABLE: &str = "?";

/// One such setting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Payer {
    /// What is remembered once the user accepted it.
    pub key: PaidBy,
    /// Its question, for people. It names no folder.
    pub text: String,
}

/// Every such setting for a process of `account` in `cwd`, whether accepted
/// or not. Blocks.
pub(crate) fn find(table: &Accounts, account: &Account, cwd: &Path) -> Vec<Payer> {
    let Some(settings) = &table.settings else {
        return Vec::new();
    };
    let name = &account.name;
    let mut files = Vec::new();
    for (up, folder) in project_folders(cwd).into_iter().enumerate() {
        for file in &settings.project {
            let place = format!("This project's {}{file}", "../".repeat(up));
            files.push((folder.join(file), place));
        }
    }
    for file in &settings.folder {
        files.push((account.folder.join(file), format!("{name}'s own {file}")));
    }
    let mut found = Vec::new();
    for (path, place) in files {
        for sets in names(table, settings, &path) {
            let text = match sets.as_str() {
                UNREADABLE => format!(
                    "{place} cannot be read. If it sets a key, requests may be paid by that \
                     key, not by {name}."
                ),
                sets => {
                    format!("{place} sets {sets}. Requests may be paid by that key, not by {name}.")
                }
            };
            let key = PaidBy {
                account: account.id.to_string(),
                file: path.to_string_lossy().into_owned(),
                sets,
            };
            found.push(Payer { key, text });
        }
    }
    found
}

/// `cwd` and the folders above it, up to the one that holds the repository;
/// without a repository only `cwd`.
fn project_folders(cwd: &Path) -> Vec<PathBuf> {
    let root = cwd.ancestors().position(|dir| dir.join(".git").exists());
    let folders = cwd.ancestors().take(root.map_or(1, |n| n + 1));
    folders.map(Path::to_owned).collect()
}

/// The names in `path` that count, each once.
fn names(table: &Accounts, settings: &Settings, path: &Path) -> Vec<String> {
    let value = match read(path) {
        Ok(None) => return Vec::new(),
        Ok(Some(value)) => value,
        Err(_) => return vec![UNREADABLE.to_owned()],
    };
    let mut names = Vec::new();
    keys(&value, &settings.keys, &mut names);
    let env = settings.env.as_ref().and_then(|env| value.get(env));
    for (name, value) in env.and_then(Value::as_object).into_iter().flatten() {
        if is_set(value) && table.diverts(name) {
            names.push(name.clone());
        }
    }
    names.sort();
    names.dedup();
    names
}

fn is_set(value: &Value) -> bool {
    !value.is_null() && value.as_str() != Some("")
}

/// The `wanted` keys at any depth: a profile can hold one too.
fn keys(value: &Value, wanted: &[String], found: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                if wanted.contains(key) && is_set(value) {
                    found.push(key.clone());
                }
                keys(value, wanted, found);
            }
        }
        Value::Array(all) => all.iter().for_each(|value| keys(value, wanted, found)),
        _ => {}
    }
}

/// The file as JSON; `None` when there is none.
fn read(path: &Path) -> io::Result<Option<Value>> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    // A pipe would block the read.
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut text = String::new();
    fs::File::open(path)?
        .take(MAX_BYTES)
        .read_to_string(&mut text)?;
    let text = text.trim_start_matches('\u{feff}');
    if text.trim().is_empty() {
        return Ok(None);
    }
    let value = match path.extension().is_some_and(|e| e == "toml") {
        true => toml::from_str(text).map_err(io::Error::other)?,
        false => serde_json::from_str(text).map_err(io::Error::other)?,
    };
    Ok(Some(value))
}
