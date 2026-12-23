//! Secrets: handles to a plugin's secret settings, and redaction.
//!
//! A secret setting (`secret = true`) keeps its value in
//! `<home>/secrets.toml`. `Secrets:Get(key)` hands the plugin a
//! [`SecretHandle`], never the value: only Net reads the value, when it
//! sends the handle as a header to one of the setting's hosts. A project
//! folder's plugin gets no secrets: the file is the user's, by plugin
//! name, and a repository could bring a plugin of the same name.
//!
//! `Secrets:Redact` and `:NamesIn` are h7-lua's scrubber.

use std::cell::RefCell;
use std::path::PathBuf;

use h7_lua::error::H7Error;
use h7_lua::{Scrubber, secret};

use super::{Caller, UNAVAILABLE, bad_argument, error};

/// One `secret = true` setting of the plugin's manifest.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SecretSetting {
    pub key: String,
    /// The key it had before, which `secrets.toml` may still use.
    pub renamed_from: Option<String>,
    /// The only hosts its value may go to.
    pub hosts: Vec<String>,
}

/// What a plugin holds for a secret: its name and where it may go. The
/// value is read only when Net sends it.
#[derive(Debug, Clone, PartialEq)]
pub struct SecretHandle {
    /// The plugin whose setting it is: only it may send it.
    pub owner: String,
    pub key: String,
    pub renamed_from: Option<String>,
    /// Normalized `hosts` entries.
    pub hosts: Vec<String>,
    /// What goes before and after the value (`Bearer ` and nothing).
    pub wrap: (String, String),
}

impl SecretHandle {
    /// `Secret:Format("Bearer {}")`: another handle, wrapped.
    pub fn format(&self, pattern: &str) -> Result<SecretHandle, H7Error> {
        if pattern.matches("{}").count() != 1 {
            return Err(bad_argument(
                "Secret:Format takes a pattern with one {} for the value, such as \"Bearer {}\"",
            ));
        }
        let (before, after) = pattern.split_once("{}").unwrap_or_default();
        Ok(SecretHandle {
            wrap: (
                format!("{before}{}", self.wrap.0),
                format!("{}{after}", self.wrap.1),
            ),
            ..self.clone()
        })
    }

    /// The header value: the value, wrapped.
    pub fn fill(&self, value: &str) -> String {
        format!("{}{value}{}", self.wrap.0, self.wrap.1)
    }
}

/// The Secrets host.
#[derive(Debug, Clone)]
pub struct SecretsHost {
    /// The H7 home, where `secrets.toml` is.
    home: PathBuf,
}

impl SecretsHost {
    pub fn new(home: impl Into<PathBuf>) -> SecretsHost {
        SecretsHost { home: home.into() }
    }

    /// `Secrets:Get(key)`: the handle of the caller's secret setting `key`,
    /// or `None` while it is unset, and always for a folder's plugin. A
    /// key that is not one of its secret settings is a wrong argument.
    pub fn get(
        &self,
        caller: &Caller,
        settings: &[SecretSetting],
        key: &str,
    ) -> Result<Option<SecretHandle>, H7Error> {
        let Some(setting) = settings.iter().find(|s| s.key == key) else {
            return Err(bad_argument(format!(
                "{} has no secret setting {key:?}: declare it with secret = true in plugin.toml",
                caller.plugin
            )));
        };
        if caller.folder_view() {
            return Ok(None);
        }
        let hosts = (setting.hosts.iter())
            .filter_map(|h| h7_manifest::hosts::normalize_host(h).ok())
            .collect();
        let handle = SecretHandle {
            owner: caller.plugin.clone(),
            key: setting.key.clone(),
            renamed_from: setting.renamed_from.clone(),
            hosts,
            wrap: Default::default(),
        };
        Ok(self.value(&handle).map(|_| handle))
    }

    /// The value behind a handle, if set. Only Net calls this.
    pub(crate) fn value(&self, handle: &SecretHandle) -> Option<String> {
        secret::value(&self.home, &handle.owner, &handle.key).or_else(|| {
            let old = handle.renamed_from.as_deref()?;
            secret::value(&self.home, &handle.owner, old)
        })
    }

    /// `Secrets:Redact(text, extraNames)`: `text` without home paths, user
    /// names, emails, tokens, keys and ids, nor the names given.
    pub fn redact(&self, text: &str, extra: &[String]) -> Result<String, H7Error> {
        with_scrubber(|s| s.scrub(text, extra))
    }

    /// `Secrets:NamesIn(text)`: the user names in its home paths.
    pub fn names_in(&self, text: &str) -> Result<Vec<String>, H7Error> {
        with_scrubber(|s| s.names(text))
    }
}

thread_local! {
    /// One scrubber per thread, made on first use: it is a Luau VM.
    static SCRUBBER: RefCell<Option<Scrubber>> = const { RefCell::new(None) };
}

fn with_scrubber<T>(
    f: impl FnOnce(&Scrubber) -> Result<T, h7_lua::ScrubError>,
) -> Result<T, H7Error> {
    SCRUBBER.with(|cell| {
        let mut cell = cell.borrow_mut();
        if cell.is_none() {
            *cell = Some(Scrubber::new().map_err(|e| error(UNAVAILABLE, e.to_string()))?);
        }
        let scrubber = cell
            .as_ref()
            .ok_or_else(|| error(UNAVAILABLE, "no scrubber"))?;
        // Text that could not be scrubbed must not be used at all.
        f(scrubber).map_err(|e| error(UNAVAILABLE, e.to_string()))
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::services::BAD_ARGUMENT;

    fn token() -> SecretSetting {
        SecretSetting {
            key: "token".into(),
            renamed_from: Some("old_token".into()),
            hosts: vec!["API.Example.com".into()],
        }
    }

    fn home_with(text: &str) -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(secret::path(home.path()), text).unwrap();
        home
    }

    #[test]
    fn get_hands_out_a_handle_without_the_value() {
        let home = home_with("[plugins.w]\ntoken = \"s3cret\"\n");
        let host = SecretsHost::new(home.path());
        let handle = host
            .get(&Caller::new("w"), &[token()], "token")
            .unwrap()
            .unwrap();
        assert_eq!(handle.owner, "w");
        assert_eq!(handle.hosts, vec!["api.example.com".to_string()]);
        assert!(!format!("{handle:?}").contains("s3cret"));
        assert_eq!(host.value(&handle).as_deref(), Some("s3cret"));
    }

    #[test]
    fn an_unset_secret_is_nil_and_a_renamed_key_is_still_read() {
        let host = SecretsHost::new(home_with("[plugins.w]\nother = \"x\"\n").path());
        assert_eq!(
            host.get(&Caller::new("w"), &[token()], "token").unwrap(),
            None
        );
        let home = home_with("[plugins.w]\nold_token = \"v\"\n");
        let host = SecretsHost::new(home.path());
        let handle = host.get(&Caller::new("w"), &[token()], "token").unwrap();
        assert_eq!(host.value(&handle.unwrap()).as_deref(), Some("v"));
    }

    #[test]
    fn a_folder_plugin_gets_no_secrets() {
        let home = home_with("[plugins.w]\ntoken = \"s3cret\"\n");
        let host = SecretsHost::new(home.path());
        let caller = Caller {
            origin: h7_lua::Origin::Folder("/repo".into()),
            ..Caller::new("w")
        };
        assert_eq!(host.get(&caller, &[token()], "token").unwrap(), None);
    }

    #[test]
    fn a_key_that_is_not_a_secret_setting_is_a_wrong_argument() {
        let host = SecretsHost::new(home_with("").path());
        let err = host.get(&Caller::new("w"), &[token()], "nope").unwrap_err();
        assert_eq!(err.code, BAD_ARGUMENT);
        assert!(err.message.contains("secret = true"), "{}", err.message);
    }

    #[test]
    fn format_wraps_and_needs_one_placeholder() {
        let handle = SecretHandle {
            owner: "w".into(),
            key: "token".into(),
            renamed_from: None,
            hosts: Vec::new(),
            wrap: Default::default(),
        };
        let bearer = handle.format("Bearer {}").unwrap();
        assert_eq!(bearer.fill("abc"), "Bearer abc");
        assert_eq!(handle.format("none").unwrap_err().code, BAD_ARGUMENT);
        assert_eq!(handle.format("{}{}").unwrap_err().code, BAD_ARGUMENT);
    }

    #[test]
    fn redact_takes_out_home_names_and_the_extra_ones() {
        let host = SecretsHost::new(home_with("").path());
        let text = "C:\\Users\\alice\\repo and /home/bob/x, ping carol";
        let names = host.names_in(text).unwrap();
        assert!(names.contains(&"alice".to_string()), "{names:?}");
        assert!(names.contains(&"bob".to_string()), "{names:?}");
        let out = host.redact(text, &["carol".to_string()]).unwrap();
        for name in ["alice", "bob", "carol"] {
            assert!(!out.contains(name), "{out}");
        }
    }
}
