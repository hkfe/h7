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
    /// The key it had before, which `secrets.toml` may still use.
    pub renamed_from: Option<String>,
    /// The only hosts its value may go to (normalized `hosts` entries).
    pub hosts: Vec<String>,
    /// What goes before and after the value (`Bearer ` and nothing).
    pub wrap: (String, String),
}

impl Secret {
    /// The header value: the value, wrapped.
    pub fn fill(&self, value: &str) -> String {
        format!("{}{value}{}", self.wrap.0, self.wrap.1)
    }

    /// Its value in the secrets file of `home`, if set.
    pub fn value(&self, home: &Path) -> Option<String> {
        value(home, &self.owner.name, &self.key).or_else(|| {
            let old = self.renamed_from.as_deref()?;
            value(home, &self.owner.name, old)
        })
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
            let (before, after) = template.split_once("{}").unwrap_or_default();
            Ok(Secret {
                wrap: (
                    format!("{before}{}", this.wrap.0),
                    format!("{}{after}", this.wrap.1),
                ),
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
            renamed_from: None,
            hosts: vec!["api.example.com".into()],
            wrap: Default::default(),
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
    fn wrapping_keeps_the_value_whole() {
        let s = secret();
        assert_eq!(s.fill("abc"), "abc");
        let bearer = Secret {
            wrap: ("Bearer ".into(), String::new()),
            ..s.clone()
        };
        assert_eq!(bearer.fill("a{}b"), "Bearer a{}b");
        // format("}{}") then format("{{}}"): `{` + `}` + value + `}`.
        let twice = Secret {
            wrap: ("{}".into(), "}".into()),
            ..s
        };
        assert_eq!(twice.fill("abc"), "{}abc}");
    }

    #[test]
    fn a_renamed_key_is_still_read() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(path(home.path()), "[plugins.w]\nold_token = \"v\"\n").unwrap();
        let s = Secret {
            renamed_from: Some("old_token".into()),
            ..secret()
        };
        assert_eq!(s.value(home.path()).as_deref(), Some("v"));
        assert_eq!(secret().value(home.path()), None);
    }

    #[test]
    fn the_file_is_found_through_another_spelling() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(path(home.path()), "").unwrap();
        std::fs::create_dir(home.path().join("sub")).unwrap();
        let other = home.path().join("sub").join("..").join(FILE);
        assert!(is_secrets_file(home.path(), &other));
        assert!(!is_secrets_file(
            home.path(),
            &home.path().join("config.toml")
        ));
    }
}
