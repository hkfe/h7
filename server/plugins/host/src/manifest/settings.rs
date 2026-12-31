//! Typed settings: what a manifest declares under `[settings.<key>]`, how
//! a value is checked, and the effective values from `config.toml`.

use std::collections::{BTreeMap, BTreeSet};

use h7_errors::codes;

use crate::manifest::Manifest;
use crate::manifest::problem::{Fix, Problem};

/// One declared setting.
#[derive(Debug, Clone)]
pub struct Setting {
    /// `^[a-z][a-z0-9_]{0,39}$`.
    pub key: String,
    pub kind: Kind,
    /// The default, already checked against `kind`. `None` only when the
    /// setting is optional.
    pub default: Option<toml::Value>,
    pub optional: bool,
    pub title: String,
    pub help: Option<String>,
    pub group: Option<String>,
    pub advanced: bool,
    /// Masked in the UI and the logs. Not a secret store: see the docs.
    pub secret: bool,
    /// A change reloads the plugin instead of raising `settings_changed`.
    pub reload: bool,
    pub deprecated: Option<String>,
    /// An older key of this setting, still read.
    pub renamed_from: Option<String>,
    /// For a secret string: the only hosts its value is sent to.
    pub hosts: Vec<String>,
    /// Schema 3: a repo's `.h7/config.toml` may set it for its folder.
    pub folder: bool,
    /// Schema 3: a thread may set it for that thread alone.
    pub thread: bool,
    /// Schema 3: it widens what the plugin does (an allow list, "run
    /// without asking"), so a folder never sets it. `None` when the
    /// manifest does not say.
    pub loosens: Option<bool>,
}

/// What a setting holds.
#[derive(Debug, Clone)]
pub enum Kind {
    Bool,
    Int {
        min: Option<i64>,
        max: Option<i64>,
    },
    /// Accepts integers.
    Float {
        min: Option<f64>,
        max: Option<f64>,
    },
    /// Accepts integers, stored as their decimal text.
    String {
        pattern: Option<Pattern>,
        min_len: Option<u32>,
        max_len: Option<u32>,
    },
    Enum {
        values: Vec<String>,
        labels: Vec<String>,
    },
    /// Accepts one scalar, as a list of it.
    List {
        item: Box<Kind>,
        min_items: Option<u32>,
        max_items: Option<u32>,
        unique: bool,
    },
    Path {
        dir: bool,
        must_exist: bool,
    },
    /// A model alias or id; any text.
    Model,
}

/// A compiled `pattern`, with its source for the docs and forms.
#[derive(Debug, Clone)]
pub struct Pattern {
    pub source: String,
    pub regex: regex_lite::Regex,
}

impl Setting {
    /// Why a folder's `.h7/config.toml` may not set it; `None` when it may
    /// (plugin API v3 spec 11.1).
    pub fn folder_refuses(&self) -> Option<&'static str> {
        if self.secret {
            Some("it is a secret")
        } else if !self.hosts.is_empty() {
            Some("it names hosts")
        } else if self.loosens == Some(true) {
            Some("it loosens what the plugin does")
        } else if !self.folder {
            Some("the plugin does not let a folder set it")
        } else {
            None
        }
    }

    /// Whether only a `Maybe` getter may read it: optional with no
    /// default, so it can be unset.
    pub fn needs_maybe(&self) -> bool {
        self.optional && self.default.is_none()
    }

    /// The getter a plugin reads it with (`apis/settings`): its kind's,
    /// as `Maybe<getter>` when it [needs one](Self::needs_maybe). Any
    /// `Maybe` getter of its kind reads it too.
    pub fn getter(&self) -> String {
        let base = self.kind.getter();
        if self.needs_maybe() {
            format!("Maybe{base}")
        } else {
            base.to_string()
        }
    }
}

impl Kind {
    /// The Settings getter that reads this kind, without `Maybe`: `Bool`,
    /// `Number` (int, float), `String` (string, enum, path, model) or
    /// `List`.
    pub fn getter(&self) -> &'static str {
        match self {
            Kind::Bool => "Bool",
            Kind::Int { .. } | Kind::Float { .. } => "Number",
            Kind::List { .. } => "List",
            Kind::String { .. } | Kind::Enum { .. } | Kind::Path { .. } | Kind::Model => "String",
        }
    }

    /// The `type` of the kind, as a manifest writes it.
    pub fn name(&self) -> &'static str {
        match self {
            Kind::Bool => "bool",
            Kind::Int { .. } => "int",
            Kind::Float { .. } => "float",
            Kind::String { .. } => "string",
            Kind::Enum { .. } => "enum",
            Kind::List { .. } => "list",
            Kind::Path { .. } => "path",
            Kind::Model => "model",
        }
    }

    /// Text kinds, where an optional `""` reads as unset.
    fn is_text(&self) -> bool {
        matches!(self, Kind::String { .. } | Kind::Path { .. } | Kind::Model)
    }
}

/// Checks a value against a setting; the value as it is stored and read
/// (an integer for a float setting becomes a float, and so on).
// h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
pub fn validate_value(s: &Setting, v: &toml::Value) -> Result<toml::Value, String> {
    check_kind(&s.kind, v)
}

// h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
fn check_kind(kind: &Kind, v: &toml::Value) -> Result<toml::Value, String> {
    use toml::Value as V;
    match (kind, v) {
        (Kind::Bool, V::Boolean(_)) => Ok(v.clone()),
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        (Kind::Bool, _) => Err(format!("expected true or false, found {}", shown(v))),
        (Kind::Int { min, max }, V::Integer(n)) => {
            if let Some(min) = min.filter(|m| n < m) {
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                return Err(format!("{n} is less than the minimum, {min}"));
            }
            if let Some(max) = max.filter(|m| n > m) {
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                return Err(format!("{n} is more than the maximum, {max}"));
            }
            Ok(v.clone())
        }
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        (Kind::Int { .. }, _) => Err(format!("expected a whole number, found {}", shown(v))),
        (Kind::Float { min, max }, V::Integer(_) | V::Float(_)) => {
            #[allow(clippy::cast_precision_loss)]
            let n = match v {
                V::Integer(n) => *n as f64,
                V::Float(f) => *f,
                _ => 0.0,
            };
            if !n.is_finite() {
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                return Err("expected a finite number".to_string());
            }
            if let Some(min) = min.filter(|m| n < *m) {
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                return Err(format!("{n} is less than the minimum, {min}"));
            }
            if let Some(max) = max.filter(|m| n > *m) {
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                return Err(format!("{n} is more than the maximum, {max}"));
            }
            Ok(V::Float(n))
        }
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        (Kind::Float { .. }, _) => Err(format!("expected a number, found {}", shown(v))),
        (
            Kind::String {
                pattern,
                min_len,
                max_len,
            },
            V::String(_) | V::Integer(_),
        ) => {
            let text = match v {
                V::String(s) => s.clone(),
                other => other.to_string(),
            };
            let len = u32::try_from(text.chars().count()).unwrap_or(u32::MAX);
            if let Some(min) = min_len.filter(|m| len < *m) {
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                return Err(format!("is {len} characters, fewer than {min}"));
            }
            if let Some(max) = max_len.filter(|m| len > *m) {
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                return Err(format!("is {len} characters, more than {max}"));
            }
            if let Some(p) = pattern.as_ref().filter(|p| !p.regex.is_match(&text)) {
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                return Err(format!("{text:?} does not match {}", p.source));
            }
            Ok(V::String(text))
        }
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        (Kind::String { .. }, _) => Err(format!("expected text, found {}", shown(v))),
        (Kind::Enum { values, .. }, V::String(s)) if values.contains(s) => Ok(v.clone()),
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        (Kind::Enum { values, .. }, _) => Err(format!(
            "expected one of {}, found {}",
            values.join(", "),
            shown(v)
        )),
        (
            Kind::List {
                item,
                min_items,
                max_items,
                unique,
            },
            _,
        ) => {
            let items: Vec<toml::Value> = match v {
                V::Array(items) => items.clone(),
                V::Table(_) | V::Datetime(_) => {
                    // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                    return Err(format!("expected a list, found {}", shown(v)));
                }
                scalar => vec![scalar.clone()],
            };
            let mut out = Vec::with_capacity(items.len());
            for (i, x) in items.iter().enumerate() {
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                out.push(check_kind(item, x).map_err(|e| format!("item {}: {e}", i + 1))?);
            }
            let n = u32::try_from(out.len()).unwrap_or(u32::MAX);
            if let Some(min) = min_items.filter(|m| n < *m) {
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                return Err(format!("has {n} items, fewer than {min}"));
            }
            if let Some(max) = max_items.filter(|m| n > *m) {
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                return Err(format!("has {n} items, more than {max}"));
            }
            if *unique {
                let mut seen = BTreeSet::new();
                if let Some(dup) = out
                    .iter()
                    .map(toml::Value::to_string)
                    .find(|s| !seen.insert(s.clone()))
                {
                    // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                    return Err(format!("lists {dup} twice"));
                }
            }
            Ok(V::Array(out))
        }
        (Kind::Path { .. } | Kind::Model, V::String(_)) => Ok(v.clone()),
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        (Kind::Path { .. }, _) => Err(format!("expected a path, found {}", shown(v))),
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        (Kind::Model, _) => Err(format!("expected a model name, found {}", shown(v))),
    }
}

fn shown(v: &toml::Value) -> String {
    match v {
        toml::Value::Table(_) => "a table".to_string(),
        toml::Value::Array(_) => "a list".to_string(),
        other => other.to_string(),
    }
}

/// A plugin's settings as the plugin reads them.
#[derive(Debug, Clone, Default)]
pub struct Effective {
    /// Each declared key: its value, or `None` for an unset optional one.
    pub values: BTreeMap<String, Option<toml::Value>>,
    pub problems: Vec<Problem>,
}

/// The settings of `m` from the whole of `config.toml`: for each key, the
/// first of `[plugins.<name>].<key>`, its `renamed_from` key, the legacy
/// `[<name>].<key>`, the default, and `None` (optional only). A value that
/// does not check falls back to the default.
pub fn effective_settings(m: &Manifest, cfg: &toml::Table) -> Effective {
    let mut out = Effective::default();
    let own = (cfg.get("plugins").and_then(toml::Value::as_table))
        .and_then(|p| p.get(&m.name))
        .and_then(toml::Value::as_table);
    let legacy = cfg.get(&m.name).and_then(toml::Value::as_table);
    let path = |key: &str| vec!["plugins".to_string(), m.name.clone(), key.to_string()];
    for s in &m.settings {
        let renamed = s.renamed_from.as_deref();
        let found = (own.and_then(|t| t.get(&s.key).map(|v| (v, path(&s.key), false))))
            .or_else(|| {
                renamed.and_then(|r| own.and_then(|t| t.get(r)).map(|v| (v, path(r), false)))
            })
            .or_else(|| {
                let legacy = legacy?;
                let (key, v) = (legacy.get(&s.key).map(|v| (s.key.as_str(), v)))
                    .or_else(|| renamed.and_then(|r| legacy.get(r).map(|v| (r, v))))?;
                Some((v, vec![m.name.clone(), key.to_string()], true))
            });
        if s.secret {
            // A secret's value lives in secrets.toml (the plugin API reads
            // it), never in config.toml: one found there is not used, and
            // its value is never repeated.
            if let Some((_, key, _)) = found {
                out.problems.push(
                    Problem::core(
                        &m.name,
                        codes::legacy::SETTING_INVALID,
                        format!("{} is a secret: it is not read from config.toml; set it in /plugins and remove it here", key.join(".")),
                    )
                    .with_key(key),
                );
            }
            out.values.insert(s.key.clone(), None);
            continue;
        }
        // An optional text setting set to "" is unset, whatever its default.
        if s.optional
            && s.kind.is_text()
            && found.as_ref().is_some_and(|(v, ..)| v.as_str() == Some(""))
        {
            out.values.insert(s.key.clone(), None);
            continue;
        }
        let value = match found {
            None => s.default.clone(),
            Some((v, key, from_legacy)) => {
                if from_legacy {
                    out.problems.push(
                        Problem::core(&m.name, codes::legacy::LEGACY_SETTING, format!("{} is read from [{}] in config.toml; it belongs under [plugins.{}]", s.key, m.name, m.name))
                            .with_key(key.clone())
                            .with_fix(Fix::MigrateLegacySettings),
                    );
                }
                match validate_value(s, v) {
                    Ok(v) => Some(v),
                    Err(e) => {
                        out.problems.push(
                            Problem::core(
                                &m.name,
                                codes::legacy::SETTING_INVALID,
                                format!("{}: {e}; using the default", key.join(".")),
                            )
                            .with_key(key)
                            .with_fix(Fix::ResetSetting(s.key.clone())),
                        );
                        s.default.clone()
                    }
                }
            }
        };
        let value = value.filter(|v| !(s.optional && s.kind.is_text() && v.as_str() == Some("")));
        out.values.insert(s.key.clone(), value);
    }
    if m.schema >= 2
        && let Some(own) = own
    {
        let known: Vec<&str> = (m.settings.iter())
            .flat_map(|s| std::iter::once(s.key.as_str()).chain(s.renamed_from.as_deref()))
            .collect();
        for key in own.keys().filter(|k| !known.contains(&k.as_str())) {
            let hint = did_you_mean(key, &known)
                .map(|k| format!("; did you mean {k}?"))
                .unwrap_or_default();
            out.problems.push(
                Problem::core(
                    &m.name,
                    codes::legacy::SETTING_UNKNOWN,
                    format!(
                        "[plugins.{}] sets {key}, which the plugin does not declare{hint}",
                        m.name
                    ),
                )
                .with_key(path(key)),
            );
        }
    }
    out
}

/// The closest of `known` to `word`, if it is close enough to be a typo.
pub fn did_you_mean<'a>(word: &str, known: &[&'a str]) -> Option<&'a str> {
    let limit = (word.chars().count() / 3).max(1);
    (known.iter())
        .map(|k| (distance(word, k), *k))
        .filter(|(d, _)| *d <= limit)
        .min()
        .map(|(_, k)| k)
}

/// Levenshtein distance, in characters.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cur = row[j + 1];
            row[j + 1] = if ca == *cb {
                prev
            } else {
                1 + prev.min(cur).min(row[j])
            };
            prev = cur;
        }
    }
    row[b.len()]
}
