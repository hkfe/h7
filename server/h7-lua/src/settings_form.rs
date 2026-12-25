//! A plugin's settings as a form (the `form` piece): built from its
//! manifest's `[settings]` and the values in `config.toml` now, with the
//! file's revision. A save checks every value first and writes nothing if
//! one is wrong (the form comes again, the error on its field); one based
//! on an older revision is refused (`h7/stale_form`) and the form comes
//! again as the file is now. A value equal to the default is removed from
//! the file. Secrets are never shown, and are not set here.

use std::collections::BTreeMap;
use std::path::Path;

use h7_core::config::{self, ConfigError, Rev, SettingChange};
use h7_manifest::{Kind, Manifest, Setting};
use h7_protocol::{Choice, FieldKind, FormField, FormOp, UiPiece};
use serde_json::Value as J;

use crate::Scripts;

/// The key of plugin `name`'s settings form.
pub fn form_key(name: &str) -> String {
    format!("settings:{name}")
}

/// What a form reply came to.
#[derive(Debug, Clone, PartialEq)]
pub enum FormAnswer {
    /// The form again: after a save (`saved`), a reset, a refused value
    /// or a stale revision.
    Again(Box<UiPiece>),
    /// Cancelled: it closes.
    Closed,
}

/// The model aliases a `model` setting offers; any other id may be typed.
const MODELS: &[&str] = &["haiku", "sonnet", "opus"];

fn field_kind(kind: &Kind) -> FieldKind {
    match kind {
        Kind::Bool => FieldKind::Toggle,
        #[allow(clippy::cast_precision_loss)]
        Kind::Int { min, max } => FieldKind::Number {
            min: min.map(|n| n as f64),
            max: max.map(|n| n as f64),
            integer: true,
        },
        Kind::Float { min, max } => FieldKind::Number {
            min: *min,
            max: *max,
            integer: false,
        },
        Kind::String {
            pattern, max_len, ..
        } => FieldKind::Text {
            pattern: pattern.as_ref().map(|p| p.source.clone()),
            max_len: *max_len,
        },
        Kind::Enum { values, labels } => FieldKind::Choice {
            options: choices(values, labels),
            free: false,
        },
        Kind::List {
            item, max_items, ..
        } => match &**item {
            Kind::Enum { values, labels } => FieldKind::Multi {
                options: choices(values, labels),
            },
            _ => FieldKind::TextList {
                max_items: *max_items,
            },
        },
        Kind::Path { dir, .. } => FieldKind::Path { dir: *dir },
        Kind::Model => FieldKind::Choice {
            options: MODELS
                .iter()
                .map(|m| Choice {
                    value: m.to_string(),
                    label: m.to_string(),
                })
                .collect(),
            free: true,
        },
    }
}

fn choices(values: &[String], labels: &[String]) -> Vec<Choice> {
    (values.iter().enumerate())
        .map(|(i, v)| Choice {
            value: v.clone(),
            label: labels.get(i).cloned().unwrap_or_else(|| v.clone()),
        })
        .collect()
}

fn to_json(v: Option<&toml::Value>) -> J {
    v.and_then(|v| serde_json::to_value(v).ok())
        .unwrap_or(J::Null)
}

/// A reply's value as TOML; `None` for `null`.
fn from_json(v: &J) -> Result<Option<toml::Value>, String> {
    Ok(Some(match v {
        J::Null => return Ok(None),
        J::Bool(b) => toml::Value::Boolean(*b),
        J::Number(n) => match n.as_i64() {
            Some(i) => toml::Value::Integer(i),
            None => toml::Value::Float(n.as_f64().ok_or("not a number")?),
        },
        J::String(s) => toml::Value::String(s.clone()),
        J::Array(items) => toml::Value::Array(
            (items.iter())
                .map(|i| from_json(i)?.ok_or_else(|| "a list cannot hold null".to_string()))
                .collect::<Result<_, _>>()?,
        ),
        J::Object(_) => return Err("not a value a setting takes".into()),
    }))
}

/// Plugin `m`'s form from `cfg` (the file at revision `rev`).
pub fn build(
    m: &Manifest,
    cfg: &toml::Table,
    rev: &Rev,
    note: Option<String>,
    errors: &BTreeMap<String, String>,
) -> UiPiece {
    let effective = h7_manifest::effective_settings(m, cfg);
    let fields = (m.settings.iter())
        .map(|s| {
            let value = if s.secret {
                serde_json::json!({ "set": false })
            } else {
                to_json(effective.values.get(&s.key).and_then(Option::as_ref))
            };
            let mut help = s.help.clone();
            if let Some(why) = &s.deprecated {
                help = Some(match help {
                    Some(h) => format!("{h} Deprecated: {why}"),
                    None => format!("Deprecated: {why}"),
                });
            }
            FormField {
                id: s.key.clone(),
                label: if s.title.is_empty() {
                    s.key.clone()
                } else {
                    s.title.clone()
                },
                help,
                group: s.group.clone(),
                advanced: s.advanced,
                kind: field_kind(&s.kind),
                value,
                default: if s.secret {
                    J::Null
                } else {
                    to_json(s.default.as_ref())
                },
                error: errors.get(&s.key).cloned(),
                secret: s.secret,
                optional: s.optional,
            }
        })
        .collect();
    UiPiece::Form {
        key: form_key(&m.name),
        title: format!("{} settings", m.name),
        fields,
        note,
        rev: rev.as_str().to_string(),
    }
}

/// What saving `value` for setting `s` writes: `None` removes the key
/// (the default, or unset), or why it cannot be saved. Also used by
/// `Plugins:SaveSettings` (h7-server's plugins_v2).
pub fn change_for(s: &Setting, value: &J) -> Result<Option<toml::Value>, String> {
    if s.secret {
        return Err("a secret is not set here: put it in secrets.toml".into());
    }
    let Some(value) = from_json(value)? else {
        if !s.optional {
            return Err("it needs a value".into());
        }
        // An optional text setting reads "" as unset, even with a default;
        // other kinds have no way to be unset over a default.
        return match (&s.default, &s.kind) {
            (Some(_), Kind::String { .. } | Kind::Path { .. } | Kind::Model) => {
                Ok(Some(toml::Value::String(String::new())))
            }
            (Some(_), _) => Err("it cannot be unset; r resets it to its default".into()),
            (None, _) => Ok(None),
        };
    };
    let value = typed_items(&s.kind, value);
    let stored = h7_manifest::validate_value(s, &value)?;
    Ok((s.default.as_ref() != Some(&stored)).then_some(stored))
}

/// A list of numbers or booleans typed as text (a window's list editor
/// sends text): each item as the value it reads as.
fn typed_items(kind: &Kind, value: toml::Value) -> toml::Value {
    let Kind::List { item, .. } = kind else {
        return value;
    };
    if !matches!(**item, Kind::Int { .. } | Kind::Float { .. } | Kind::Bool) {
        return value;
    }
    let toml::Value::Array(items) = value else {
        return value;
    };
    toml::Value::Array(
        (items.into_iter())
            .map(|i| match &i {
                toml::Value::String(text) => format!("v = {}", text.trim())
                    .parse::<toml::Table>()
                    .ok()
                    .and_then(|mut t| t.remove("v"))
                    .unwrap_or(i),
                _ => i,
            })
            .collect(),
    )
}

/// The older names of setting `s` to clear with it: not one another
/// setting is or was also called.
pub fn old_names(m: &Manifest, s: &Setting) -> Vec<String> {
    (s.renamed_from.iter())
        .filter(|old| {
            !(m.settings.iter()).any(|o| {
                o.key != s.key
                    && (o.key == **old || o.renamed_from.as_deref() == Some(old.as_str()))
            })
        })
        .cloned()
        .collect()
}

const STALE: &str = "h7/stale_form: config.toml changed elsewhere; reloaded, nothing saved";

/// Saves `values` (by setting key) of plugin `m` in `home`, based on
/// revision `rev`: the form after it.
pub fn save(home: &Path, m: &Manifest, rev: &str, values: &BTreeMap<String, J>) -> UiPiece {
    let mut errors = BTreeMap::new();
    let mut changes = Vec::new();
    for (key, value) in values {
        let Some(s) = m.settings.iter().find(|s| s.key == *key) else {
            errors.insert(key.clone(), "not a setting of this plugin".to_string());
            continue;
        };
        match change_for(s, value) {
            Ok(v) => changes.push(SettingChange {
                key: key.clone(),
                old_names: old_names(m, s),
                value: v,
            }),
            Err(e) => {
                errors.insert(key.clone(), e);
            }
        }
    }
    let based_on = Rev::from_text(rev);
    if errors.is_empty() {
        match config::set_plugin_settings(home, &m.name, &changes, Some(&based_on)) {
            Ok(_) => return fresh(home, m, Some("saved".into()), &BTreeMap::new()),
            Err(ConfigError::Stale { .. }) => {
                return fresh(home, m, Some(STALE.into()), &BTreeMap::new());
            }
            Err(e) => return fresh(home, m, Some(format!("not saved: {e}")), &BTreeMap::new()),
        }
    }
    // The file changed meanwhile: what the form showed is gone, so are
    // its errors.
    if config::rev(home).is_ok_and(|now| now != based_on) {
        return fresh(home, m, Some(STALE.into()), &BTreeMap::new());
    }
    // Nothing is written while a value is wrong; the form as it was,
    // with the errors (a key that is no setting is named here, as it has
    // no field).
    let unknown: Vec<&str> = (errors.keys())
        .filter(|k| !m.settings.iter().any(|s| s.key == **k))
        .map(String::as_str)
        .collect();
    let note = match unknown.is_empty() {
        true => "not saved: fix the values marked".to_string(),
        false => format!(
            "not saved: not settings of {}: {}",
            m.name,
            unknown.join(", ")
        ),
    };
    fresh(home, m, Some(note), &errors)
}

/// Resets setting `key` of plugin `m` (and its older names, and the legacy
/// table's) in one write.
pub fn reset(home: &Path, m: &Manifest, rev: &str, key: &str) -> UiPiece {
    let Some(s) = m.settings.iter().find(|s| s.key == key) else {
        return fresh(
            home,
            m,
            Some(format!("{key} is not a setting")),
            &BTreeMap::new(),
        );
    };
    let change = SettingChange {
        key: key.to_string(),
        old_names: old_names(m, s),
        value: None,
    };
    let based_on = Rev::from_text(rev);
    let note = match config::set_plugin_settings(home, &m.name, &[change], Some(&based_on)) {
        Ok(_) => format!("{} reset to its default", label(s)),
        Err(ConfigError::Stale { .. }) => {
            "h7/stale_form: config.toml changed elsewhere; reloaded, nothing reset".to_string()
        }
        Err(e) => format!("not reset: {e}"),
    };
    fresh(home, m, Some(note), &BTreeMap::new())
}

fn label(s: &Setting) -> &str {
    if s.title.is_empty() { &s.key } else { &s.title }
}

/// The form as the file is now.
fn fresh(
    home: &Path,
    m: &Manifest,
    note: Option<String>,
    errors: &BTreeMap<String, String>,
) -> UiPiece {
    match config::get_all(home) {
        Ok((cfg, rev)) => build(m, &cfg, &rev, note, errors),
        Err(e) => build(
            m,
            &toml::Table::new(),
            &Rev::from_text(""),
            Some(format!("config.toml cannot be read: {e}")),
            errors,
        ),
    }
}

impl Scripts {
    /// Plugin `name`'s settings form, or why there is none.
    pub fn settings_form(&self, name: &str) -> Result<UiPiece, String> {
        let (home, m) = self.form_parts(name)?;
        Ok(fresh(&home, &m, None, &BTreeMap::new()))
    }

    /// Answers plugin `name`'s settings form.
    pub fn settings_reply(
        &self,
        name: &str,
        rev: &str,
        op: &FormOp,
        values: &BTreeMap<String, J>,
    ) -> Result<FormAnswer, String> {
        let (home, m) = self.form_parts(name)?;
        Ok(match op {
            FormOp::Cancel => FormAnswer::Closed,
            FormOp::Save => FormAnswer::Again(Box::new(save(&home, &m, rev, values))),
            FormOp::Reset { field } => FormAnswer::Again(Box::new(reset(&home, &m, rev, field))),
        })
    }

    fn form_parts(
        &self,
        name: &str,
    ) -> Result<(std::path::PathBuf, std::rc::Rc<Manifest>), String> {
        let core = (self.setup.core.as_ref()).ok_or("settings need H7's home")?;
        let r = self.registry.borrow();
        let Some((m, _)) = r.settings.plugins.get(name) else {
            return Err(match r.sources.contains_key(name) {
                true => format!("{name} has no settings (its plugin.toml declares none)"),
                false => format!("no plugin {name} here"),
            });
        };
        if m.settings.is_empty() {
            return Err(format!(
                "{name} has no settings (its plugin.toml declares none)"
            ));
        }
        Ok((core.h7_home().to_path_buf(), std::rc::Rc::clone(m)))
    }
}
