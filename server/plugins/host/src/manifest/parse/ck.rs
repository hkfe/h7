//! The checker: reads values at their key and collects problems.

use h7_errors::{Code, codes};
use toml::{Table, Value};

use super::MAX_PROBLEMS;
use crate::manifest::doc::Doc;
use crate::manifest::problem::{Problem, Severity};

/// The checker: collects problems as it reads, each at its key.
pub(super) struct Ck<'a> {
    pub(super) doc: &'a Doc,
    pub(super) plugin: String,
    pub(super) problems: Vec<Problem>,
    /// Schema 1: wrong values are warnings and are left out.
    pub(super) lenient: bool,
    /// Schema 1 in a folder: the `--!` headers give the permissions, so
    /// the `permissions` list's names are not checked (only its shape).
    pub(super) headers_rule: bool,
}

impl Ck<'_> {
    pub(super) fn bad(&mut self, key: Vec<String>, message: impl Into<String>) {
        if self.problems.len() >= MAX_PROBLEMS {
            return;
        }
        let level = if self.lenient {
            Severity::Warn
        } else {
            Severity::Error
        };
        let at = self.doc.at(&key);
        let mut p = Problem::core(&self.plugin, codes::MANIFEST_INVALID, message)
            .with_key(key)
            .with_level(level);
        p.at = at;
        self.problems.push(p);
    }

    /// An error with its own code, where [`Ck::bad`] gives
    /// `h7/manifest_invalid`.
    pub(super) fn refuse(&mut self, code: Code, key: Vec<String>, message: impl Into<String>) {
        if self.problems.len() >= MAX_PROBLEMS {
            return;
        }
        let at = self.doc.at(&key);
        let mut p = Problem::core(&self.plugin, code, message)
            .with_key(key)
            .with_level(Severity::Error);
        p.at = at;
        self.problems.push(p);
    }

    pub(super) fn warn(&mut self, code: Code, key: Vec<String>, message: impl Into<String>) {
        let at = self.doc.at(&key);
        let mut p = Problem::core(&self.plugin, code, message)
            .with_key(key)
            .with_level(Severity::Warn);
        p.at = at;
        self.problems.push(p);
    }

    /// Refuses keys of `t` not in `allowed` (`x-*` keys are always free).
    pub(super) fn only(&mut self, t: &Table, at: &[String], allowed: &[&str]) {
        for key in t.keys() {
            if !allowed.contains(&key.as_str()) && !key.starts_with("x-") {
                let mut p = at.to_vec();
                p.push(key.clone());
                let hint = crate::manifest::did_you_mean(key, allowed)
                    .map(|k| format!("; did you mean {k}?"))
                    .unwrap_or_default();
                let place = if at.is_empty() {
                    "a manifest".to_string()
                } else {
                    format!("[{}]", at.join("."))
                };
                self.bad(p, format!("unknown key {key:?} in {place}{hint}"));
            }
        }
    }

    pub(super) fn get<'t>(
        &mut self,
        t: &'t Table,
        at: &[String],
        key: &str,
    ) -> Option<(&'t Value, Vec<String>)> {
        let mut p = at.to_vec();
        p.push(key.to_string());
        t.get(key).map(|v| (v, p))
    }

    pub(super) fn string(&mut self, t: &Table, at: &[String], key: &str) -> Option<String> {
        let (v, p) = self.get(t, at, key)?;
        match v.as_str() {
            Some(s) => Some(s.to_string()),
            None => {
                self.bad(p, format!("{key} must be text"));
                None
            }
        }
    }

    pub(super) fn required_string(
        &mut self,
        t: &Table,
        at: &[String],
        key: &str,
    ) -> Option<String> {
        if !t.contains_key(key) {
            let place = if at.is_empty() {
                String::new()
            } else {
                format!(" in [{}]", at.join("."))
            };
            let mut p = at.to_vec();
            p.push(key.to_string());
            self.bad(p, format!("{key} is required{place}"));
            return None;
        }
        self.string(t, at, key)
    }

    pub(super) fn boolean(&mut self, t: &Table, at: &[String], key: &str) -> Option<bool> {
        let (v, p) = self.get(t, at, key)?;
        match v.as_bool() {
            Some(b) => Some(b),
            None => {
                self.bad(p, format!("{key} must be true or false"));
                None
            }
        }
    }

    pub(super) fn integer(&mut self, t: &Table, at: &[String], key: &str) -> Option<i64> {
        let (v, p) = self.get(t, at, key)?;
        match v.as_integer() {
            Some(n) => Some(n),
            None => {
                self.bad(p, format!("{key} must be a whole number"));
                None
            }
        }
    }

    pub(super) fn unsigned(&mut self, t: &Table, at: &[String], key: &str) -> Option<u32> {
        let n = self.integer(t, at, key)?;
        match u32::try_from(n) {
            Ok(n) => Some(n),
            Err(_) => {
                self.bad(path_of(at, key), format!("{key} must be 0 or more"));
                None
            }
        }
    }

    pub(super) fn number(&mut self, t: &Table, at: &[String], key: &str) -> Option<f64> {
        let (v, p) = self.get(t, at, key)?;
        match v {
            #[allow(clippy::cast_precision_loss)]
            Value::Integer(n) => Some(*n as f64),
            Value::Float(f) if f.is_finite() => Some(*f),
            _ => {
                self.bad(p, format!("{key} must be a number"));
                None
            }
        }
    }

    /// A list of text. With `scalar`, one string is a list of it.
    pub(super) fn strings(
        &mut self,
        t: &Table,
        at: &[String],
        key: &str,
        scalar: bool,
    ) -> Option<Vec<String>> {
        let (v, p) = self.get(t, at, key)?;
        match v {
            Value::String(s) if scalar => Some(vec![s.clone()]),
            Value::Array(items) => {
                let mut out = Vec::new();
                for (i, item) in items.iter().enumerate() {
                    match item.as_str() {
                        Some(s) => out.push(s.to_string()),
                        None => {
                            let mut p = p.clone();
                            p.push(i.to_string());
                            self.bad(p, format!("{key} must be a list of text"));
                            return None;
                        }
                    }
                }
                Some(out)
            }
            _ => {
                self.bad(p, format!("{key} must be a list of text"));
                None
            }
        }
    }

    pub(super) fn table<'t>(
        &mut self,
        t: &'t Table,
        at: &[String],
        key: &str,
    ) -> Option<&'t Table> {
        let (v, p) = self.get(t, at, key)?;
        match v.as_table() {
            Some(t) => Some(t),
            None => {
                self.bad(p, format!("{key} must be a table"));
                None
            }
        }
    }

    pub(super) fn version(
        &mut self,
        t: &Table,
        at: &[String],
        key: &str,
    ) -> Option<semver::Version> {
        let text = self.string(t, at, key)?;
        match semver::Version::parse(&text) {
            Ok(v) if !v.build.is_empty() => {
                self.bad(
                    path_of(at, key),
                    format!(
                        "{key} {text:?} has build metadata (+...), which manifests do not allow"
                    ),
                );
                None
            }
            Ok(v) => Some(v),
            Err(e) => {
                self.bad(
                    path_of(at, key),
                    format!("{key} {text:?} is not a version such as 1.2.3: {e}"),
                );
                None
            }
        }
    }

    pub(super) fn req(&mut self, text: &str, p: Vec<String>) -> Option<semver::VersionReq> {
        match semver::VersionReq::parse(text) {
            Ok(r) => Some(r),
            Err(e) => {
                self.bad(
                    p,
                    format!("{text:?} is not a version range such as ^1.2: {e}"),
                );
                None
            }
        }
    }
}

pub(super) fn path_of(at: &[String], key: &str) -> Vec<String> {
    let mut p = at.to_vec();
    p.push(key.to_string());
    p
}
