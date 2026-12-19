//! Secrets: the values of a plugin's `secret = true` settings. They live
//! in `<home>/secrets.toml`, never in `config.toml`:
//!
//! ```toml
//! [plugins.weather]
//! api_key = "..."
//! ```
//!
//! A plugin reads one as `h7.settings.<key>` and gets a handle, never the
//! value: `tostring` shows only its name, it cannot be encoded, stored or
//! sent on the bus, and only `h7.http` accepts it, as a header value, for
//! the hosts its setting lists (`hosts = [...]`). H7 reads the value and
//! puts it in the header when it sends the request. `h7.fs.read` cannot
//! read the file.
//!
//! A project folder's plugin gets no secrets: the file is the user's, by
//! plugin name, and a repository could bring a plugin of the same name.

use std::path::{Path, PathBuf};

use mlua::{UserData, UserDataMethods};

use crate::PluginId;
use crate::error::bad_argument;

/// The file, in the H7 home.
pub const FILE: &str = "secrets.toml";

/// What a plugin holds for one secret setting.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Secret {
    /// The plugin whose setting it is: only it may send it.
    pub owner: PluginId,
    pub key: String,
    /// The only hosts its value may go to (normalized `hosts` entries).
    pub hosts: Vec<String>,
    /// How the value is sent: `{}` is the value (`Bearer {}`).
    pub template: String,
}

impl Secret {
    /// The header value: the template with the value in it.
    pub fn fill(&self, value: &str) -> String {
        self.template.replacen("{}", value, 1)
    }
}

impl UserData for Secret {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("format", |_, this, template: String| {
            if template.matches("{}").count() != 1 {
                return Err(bad_argument(
                    "secret:format takes a template with one {} for the value, such as \"Bearer {}\"",
                ));
            }
            // Each template has one {}, so the result has one too.
            Ok(Secret {
                template: template.replacen("{}", &this.template, 1),
                ..this.clone()
            })
        });
        methods.add_meta_method(mlua::MetaMethod::ToString, |_, this, ()| {
            Ok(format!("<secret {}>", this.key))
        });
    }
}

/// Where the secrets are, in `home`.
pub fn path(home: &Path) -> PathBuf {
    home.join(FILE)
}

/// The value of plugin `plugin`'s secret `key`, if the file sets it to a
/// non-empty string.
pub fn value(home: &Path, plugin: &str, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(path(home)).ok()?;
    let table: toml::Table = toml::from_str(&text).ok()?;
    let value = table.get("plugins")?.get(plugin)?.get(key)?.as_str()?;
    (!value.is_empty()).then(|| value.to_string())
}

/// Whether `path` is the secrets file of `home` (also through a link or
/// another spelling of the same path).
pub fn is_secrets_file(home: &Path, path: &Path) -> bool {
    let file = self::path(home);
    if path == file {
        return true;
    }
    match (std::fs::canonicalize(path), std::fs::canonicalize(&file)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::Origin;

    fn secret() -> Secret {
        Secret {
            owner: PluginId {
                name: "w".into(),
                origin: Origin::Home,
            },
            key: "token".into(),
            hosts: vec!["api.example.com".into()],
            template: "{}".into(),
        }
    }

    #[test]
    fn a_value_is_read_by_plugin_and_key() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            path(home.path()),
            "[plugins.w]\ntoken = \"s3cret\"\nempty = \"\"\n[plugins.other]\ntoken = \"x\"\n",
        )
        .unwrap();
        assert_eq!(value(home.path(), "w", "token").as_deref(), Some("s3cret"));
        assert_eq!(value(home.path(), "w", "empty"), None);
        assert_eq!(value(home.path(), "w", "missing"), None);
        assert_eq!(value(home.path(), "nobody", "token"), None);
    }

    #[test]
    fn templates_wrap_the_value_once() {
        let s = secret();
        assert_eq!(s.fill("abc"), "abc");
        let bearer = Secret {
            template: "Bearer {}".into(),
            ..s
        };
        assert_eq!(bearer.fill("a{}b"), "Bearer a{}b");
    }

    #[test]
    fn the_file_is_found_through_another_spelling() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(path(home.path()), "").unwrap();
        let other = home.path().join(".").join(FILE);
        assert!(is_secrets_file(home.path(), &other));
        assert!(!is_secrets_file(
            home.path(),
            &home.path().join("config.toml")
        ));
    }
}
