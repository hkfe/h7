//! Plugin secrets, kept as 0.5 kept them: the value of a plugin's
//! `secret = true` setting lives in the same `secrets.toml` as the vault,
//! in a table of its own:
//!
//! ```toml
//! [secrets]
//! "GITHUB_TOKEN" = "..."
//!
//! [plugins."weather"]
//! "api_key" = "..."
//! ```
//!
//! The person writes them there by hand, as in 0.5, and the 0.5 import
//! adds the 0.5 ones ([`add_plugin_secrets`]). No plugin and no client ever
//! reads a value: [`plugin_value`] is for the net service, which puts it in
//! a request header for the plugin that owns it (the caller's own name,
//! from its address, never an argument). The Warden's vault reads only
//! `[secrets]`; this module reads and keeps the `[plugins.<name>]` tables,
//! so a vault write never drops them.
//!
//! A file holding anything else (a key before any table, another table,
//! a value that is not a string) is never rewritten: a write is refused
//! with [`FOREIGN`], so nothing in it is lost.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use zeroize::{Zeroize, Zeroizing};

/// Why a write was refused.
pub(crate) const FOREIGN: &str = "secrets.toml holds entries other than [secrets] and [plugins.<name>] tables of strings; fix it by hand";

/// The `[plugins.<name>]` tables: plugin, key, value. No `Debug`: it holds
/// values.
#[derive(Default)]
pub(crate) struct PluginSecrets(pub(crate) BTreeMap<String, BTreeMap<String, Zeroizing<String>>>);

impl PluginSecrets {
    /// The value of `plugin`'s `key`, if set to a non-empty string.
    pub(crate) fn get(&self, plugin: &str, key: &str) -> Option<&Zeroizing<String>> {
        self.0
            .get(plugin)
            .and_then(|keys| keys.get(key))
            .filter(|v| !v.is_empty())
    }

    /// The keys of `plugin` set to a non-empty string, in order.
    pub(crate) fn keys(&self, plugin: &str) -> Vec<String> {
        self.0
            .get(plugin)
            .map(|keys| {
                keys.iter()
                    .filter(|(_, v)| !v.is_empty())
                    .map(|(k, _)| k.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The plugins with a value set, in order.
    pub(crate) fn plugins(&self) -> Vec<String> {
        self.0
            .iter()
            .filter(|(_, keys)| keys.values().any(|v| !v.is_empty()))
            .map(|(p, _)| p.clone())
            .collect()
    }

    /// The file text of these tables, after the vault's: one
    /// `[plugins."<name>"]` table each, keys and values quoted. Zeroized on
    /// drop; the capacity is reserved first so no unwiped copy is left by a
    /// reallocation.
    pub(crate) fn to_toml(&self) -> Zeroizing<String> {
        let cap = self
            .0
            .iter()
            .map(|(p, keys)| {
                p.len() * 6
                    + 16
                    + keys
                        .iter()
                        .map(|(k, v)| k.len() * 6 + v.len() * 6 + 8)
                        .sum::<usize>()
            })
            .sum::<usize>();
        let mut out = Zeroizing::new(String::with_capacity(cap));
        for (plugin, keys) in &self.0 {
            if keys.is_empty() {
                continue;
            }
            out.push_str("\n[plugins.\"");
            push_escaped(&mut out, plugin);
            out.push_str("\"]\n");
            for (key, value) in keys {
                out.push('"');
                push_escaped(&mut out, key);
                out.push_str("\" = \"");
                push_escaped(&mut out, value);
                out.push_str("\"\n");
            }
        }
        out
    }
}

/// `s` as the inside of a TOML basic string (the vault's own escaping).
fn push_escaped(out: &mut String, s: &str) {
    use std::fmt::Write as _;
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04X}", u32::from(c));
            }
            c => out.push(c),
        }
    }
}

/// A parsed file whose strings are zeroed on drop.
struct Scrubbed(toml::Table);

impl Drop for Scrubbed {
    fn drop(&mut self) {
        for (_, value) in self.0.iter_mut() {
            scrub(value);
        }
    }
}

fn scrub(value: &mut toml::Value) {
    match value {
        toml::Value::String(s) => s.zeroize(),
        toml::Value::Array(items) => items.iter_mut().for_each(scrub),
        toml::Value::Table(table) => {
            for (_, v) in table.iter_mut() {
                scrub(v);
            }
        }
        toml::Value::Integer(_)
        | toml::Value::Float(_)
        | toml::Value::Boolean(_)
        | toml::Value::Datetime(_) => {}
    }
}

/// Why a file could not be read as plugin secrets. Never quotes the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Unusable {
    /// Not UTF-8 or not TOML.
    Unreadable(&'static str),
    /// Readable, but holds something a rewrite would drop.
    Foreign,
}

/// The `[plugins.<name>]` tables of a whole file's bytes. Every other
/// top-level entry but `[secrets]` (the vault's) is [`Unusable::Foreign`],
/// and so is a plugin value that is not a string.
pub(crate) fn parse(bytes: &[u8]) -> Result<PluginSecrets, Unusable> {
    let text = std::str::from_utf8(bytes).map_err(|_| Unusable::Unreadable("not UTF-8"))?;
    // The toml error quotes the line it failed on: never shown.
    let table: toml::Table =
        toml::from_str(text).map_err(|_| Unusable::Unreadable("not valid TOML"))?;
    let mut table = Scrubbed(table);
    let mut out = PluginSecrets::default();
    for (top, value) in table.0.iter_mut() {
        match (top.as_str(), value) {
            ("secrets", toml::Value::Table(_)) => {}
            ("plugins", toml::Value::Table(plugins)) => {
                for (plugin, keys) in plugins.iter_mut() {
                    let toml::Value::Table(keys) = keys else {
                        return Err(Unusable::Foreign);
                    };
                    let mut kept = BTreeMap::new();
                    for (key, v) in keys.iter_mut() {
                        let toml::Value::String(v) = v else {
                            return Err(Unusable::Foreign);
                        };
                        // Moved, not copied: the parsed string becomes the
                        // zeroized value.
                        kept.insert(key.clone(), Zeroizing::new(std::mem::take(v)));
                    }
                    out.0.insert(plugin.clone(), kept);
                }
            }
            _ => return Err(Unusable::Foreign),
        }
    }
    Ok(out)
}

/// The `[plugins.<name>]` string values of a file's bytes, skipping
/// everything else (a 0.5 file, or one with entries this module does not
/// keep). A file that is not UTF-8 TOML has none.
pub(crate) fn parse_plugins_only(bytes: &[u8]) -> PluginSecrets {
    let mut out = PluginSecrets::default();
    let Ok(text) = std::str::from_utf8(bytes) else {
        return out;
    };
    let Ok(table) = toml::from_str::<toml::Table>(text) else {
        return out;
    };
    let mut table = Scrubbed(table);
    let Some(toml::Value::Table(plugins)) = table.0.get_mut("plugins") else {
        return out;
    };
    for (plugin, keys) in plugins.iter_mut() {
        let toml::Value::Table(keys) = keys else {
            continue;
        };
        let mut kept = BTreeMap::new();
        for (key, v) in keys.iter_mut() {
            if let toml::Value::String(v) = v {
                kept.insert(key.clone(), Zeroizing::new(std::mem::take(v)));
            }
        }
        out.0.insert(plugin.clone(), kept);
    }
    out
}

/// The bytes of the file at `path`, at most `max` (one more is read, so a
/// larger file is refused), in one zeroed buffer allocated once. A missing
/// file is `None`.
pub(crate) fn read_bytes(path: &Path, max: usize) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let limit = u64::try_from(max).unwrap_or(u64::MAX).saturating_add(1);
    let len = file.metadata().map(|m| m.len()).unwrap_or(limit).min(limit);
    let cap = usize::try_from(len).unwrap_or(max).saturating_add(1);
    let mut bytes = Zeroizing::new(Vec::with_capacity(cap));
    file.take(limit).read_to_end(&mut bytes)?;
    if bytes.len() > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("larger than {max} bytes"),
        ));
    }
    Ok(Some(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_tables_are_read_and_written_back_the_same() {
        let text = b"[secrets]\nA = \"fake-a\"\n[plugins.w]\nkey = \"fake-k\"\nempty = \"\"\n[plugins.\"x-y\"]\n\"a b\" = \"fake \\\"q\\\"\\n[x]\"\n";
        let p = parse(text).ok().unwrap_or_default();
        assert_eq!(p.get("w", "key").map(|v| v.as_str()), Some("fake-k"));
        assert_eq!(p.get("w", "empty"), None);
        assert_eq!(p.keys("w"), ["key"]);
        assert_eq!(p.plugins(), ["w", "x-y"]);
        let again = parse(p.to_toml().as_bytes()).ok().unwrap_or_default();
        assert_eq!(
            again.get("x-y", "a b").map(|v| v.as_str()),
            Some("fake \"q\"\n[x]")
        );
        assert_eq!(again.keys("w"), ["key"]);
    }

    #[test]
    fn anything_a_rewrite_would_drop_is_foreign() {
        for bytes in [
            &b"A = \"fake\"\n"[..],
            b"[other]\nA = \"fake\"\n",
            b"[plugins]\nw = \"fake\"\n",
            b"[plugins.w]\nn = 1\n",
            b"[plugins.w.deep]\nk = \"fake\"\n",
            b"[[secrets]]\n",
        ] {
            assert_eq!(
                parse(bytes).err(),
                Some(Unusable::Foreign),
                "{}",
                String::from_utf8_lossy(bytes)
            );
        }
        assert_eq!(
            parse(b"[plugins.w\n").err(),
            Some(Unusable::Unreadable("not valid TOML"))
        );
        assert!(parse(b"").is_ok());
        assert!(parse(b"[secrets]\n").is_ok());
    }

    #[test]
    fn the_lenient_reader_takes_plugin_strings_and_skips_the_rest() {
        let p = parse_plugins_only(
            b"top = 1\n[other]\nx = \"fake\"\n[plugins.w]\nkey = \"fake-k\"\nn = 2\n",
        );
        assert_eq!(p.keys("w"), ["key"]);
        assert!(parse_plugins_only(b"[plugins.w\n").plugins().is_empty());
    }
}
