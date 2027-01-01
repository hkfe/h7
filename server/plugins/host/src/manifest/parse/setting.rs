//! One `[settings.<key>]` table.

use std::collections::BTreeSet;

use toml::{Table, Value};

use super::ck::{Ck, path_of};
use super::names::setting_key;
use crate::manifest::hosts::{host_covered, normalize_host};
use crate::manifest::settings::{Kind, Pattern, Setting, validate_value};

pub(super) const SETTING_KEYS: &[&str] = &[
    "type",
    "default",
    "optional",
    "title",
    "help",
    "group",
    "advanced",
    "secret",
    "reload",
    "deprecated",
    "renamed_from",
    "hosts",
    "min",
    "max",
    "pattern",
    "min_len",
    "max_len",
    "values",
    "labels",
    "item",
    "min_items",
    "max_items",
    "unique",
    "dir",
    "must_exist",
];

/// The keys only a schema-3 setting has (plugin API v3 spec 11.1).
pub(super) const V3_KEYS: &[&str] = &["folder", "thread", "loosens"];

pub(super) fn parse_setting(
    ck: &mut Ck<'_>,
    key: &str,
    s: &Table,
    p: &[String],
    network: &[String],
    v3: bool,
) -> Option<Setting> {
    if v3 {
        let mut keys = SETTING_KEYS.to_vec();
        keys.extend(V3_KEYS);
        ck.only(s, p, &keys);
    } else {
        ck.only(s, p, SETTING_KEYS);
    }
    let kind = parse_kind(ck, s, p, true)?;
    let optional = ck.boolean(s, p, "optional").unwrap_or(false);
    let secret = ck.boolean(s, p, "secret").unwrap_or(false);
    let mut setting = Setting {
        key: key.to_string(),
        kind,
        default: None,
        optional,
        title: ck
            .string(s, p, "title")
            .unwrap_or_else(|| key.replace('_', " ")),
        help: ck.string(s, p, "help"),
        group: ck.string(s, p, "group"),
        advanced: ck.boolean(s, p, "advanced").unwrap_or(false),
        secret,
        reload: ck.boolean(s, p, "reload").unwrap_or(false),
        deprecated: ck.string(s, p, "deprecated"),
        renamed_from: ck.string(s, p, "renamed_from"),
        hosts: Vec::new(),
        folder: v3 && ck.boolean(s, p, "folder").unwrap_or(false),
        thread: v3 && ck.boolean(s, p, "thread").unwrap_or(false),
        loosens: if v3 {
            ck.boolean(s, p, "loosens")
        } else {
            None
        },
    };
    if setting.folder && (secret || s.contains_key("hosts")) {
        ck.bad(
            path_of(p, "folder"),
            "a secret setting, or one with hosts, cannot be set by a folder",
        );
    }
    if setting.folder && setting.loosens == Some(true) {
        ck.bad(
            path_of(p, "folder"),
            "a setting that loosens what the plugin does cannot be set by a folder",
        );
    }
    if let Some(old) = &setting.renamed_from
        && (!setting_key(old) || old == key)
    {
        ck.bad(
            path_of(p, "renamed_from"),
            format!("renamed_from {old:?} must be another setting name"),
        );
    }
    match s.get("default") {
        Some(v) => match validate_value(&setting, v) {
            Ok(v) => setting.default = Some(v),
            Err(e) => ck.bad(path_of(p, "default"), format!("the default {e}")),
        },
        None if !optional => ck.bad(
            path_of(p, "default"),
            "a setting needs a default, unless it is optional = true",
        ),
        None => {}
    }
    if s.contains_key("hosts") {
        let hp = path_of(p, "hosts");
        if !secret || !matches!(setting.kind, Kind::String { .. }) {
            ck.bad(
                hp,
                "hosts is only for a secret = true, type = \"string\" setting",
            );
        } else if let Some(hosts) = ck.strings(s, p, "hosts", false) {
            for host in hosts {
                match normalize_host(&host) {
                    Ok(h) if host_covered(&h, network) => setting.hosts.push(h),
                    Ok(h) => {
                        let net = if v3 {
                            "[services] net hosts"
                        } else {
                            "[permissions] network"
                        };
                        ck.bad(hp.clone(), format!("{h} is not under {net}"));
                    }
                    Err(e) => ck.bad(hp.clone(), e),
                }
            }
            if setting.hosts.is_empty() && !ck.problems.iter().any(|x| x.key == hp) {
                ck.bad(hp, "hosts lists no hosts");
            }
        }
    }
    Some(setting)
}

/// The kind of a setting (`type` and its parameters), or of a list's
/// `item` (`top` false: no lists of lists).
pub(super) fn parse_kind(ck: &mut Ck<'_>, s: &Table, p: &[String], top: bool) -> Option<Kind> {
    let ty = ck.required_string(s, p, "type")?;
    let kind = match ty.as_str() {
        "bool" => Kind::Bool,
        "int" => {
            let (min, max) = (ck.integer(s, p, "min"), ck.integer(s, p, "max"));
            if let (Some(a), Some(b)) = (min, max)
                && a > b
            {
                ck.bad(path_of(p, "min"), "min is more than max");
            }
            Kind::Int { min, max }
        }
        "float" => {
            let (min, max) = (ck.number(s, p, "min"), ck.number(s, p, "max"));
            if let (Some(a), Some(b)) = (min, max)
                && a > b
            {
                ck.bad(path_of(p, "min"), "min is more than max");
            }
            Kind::Float { min, max }
        }
        "string" => {
            let pattern =
                ck.string(s, p, "pattern").and_then(|source| {
                    match regex_lite::Regex::new(&source) {
                        Ok(regex) => Some(Pattern { source, regex }),
                        Err(e) => {
                            ck.bad(
                                path_of(p, "pattern"),
                                format!("pattern is not a valid regular expression: {e}"),
                            );
                            None
                        }
                    }
                });
            let (min_len, max_len) = (ck.unsigned(s, p, "min_len"), ck.unsigned(s, p, "max_len"));
            check_range(ck, p, "len", min_len, max_len);
            Kind::String {
                pattern,
                min_len,
                max_len,
            }
        }
        "enum" => {
            let values = ck.strings(s, p, "values", false).unwrap_or_default();
            if values.is_empty() {
                ck.bad(path_of(p, "values"), "an enum needs values = [...]");
            }
            let mut seen = BTreeSet::new();
            if let Some(dup) = values.iter().find(|v| !seen.insert(*v)) {
                ck.bad(path_of(p, "values"), format!("{dup:?} is listed twice"));
            }
            let labels = ck.strings(s, p, "labels", false).unwrap_or_default();
            if !labels.is_empty() && labels.len() != values.len() {
                ck.bad(
                    path_of(p, "labels"),
                    "labels must have one label for each value",
                );
            }
            Kind::Enum { values, labels }
        }
        "list" if top => {
            let item = match s.get("item") {
                None => {
                    ck.bad(
                        path_of(p, "item"),
                        "a list needs item = \"<type>\" or item = { type = \"...\", ... }",
                    );
                    return None;
                }
                Some(Value::String(ty)) => {
                    let mut t = Table::new();
                    t.insert("type".to_string(), Value::String(ty.clone()));
                    parse_kind(ck, &t, &path_of(p, "item"), false)?
                }
                Some(Value::Table(t)) => {
                    let ip = path_of(p, "item");
                    ck.only(
                        t,
                        &ip,
                        &[
                            "type",
                            "min",
                            "max",
                            "pattern",
                            "min_len",
                            "max_len",
                            "values",
                            "labels",
                            "dir",
                            "must_exist",
                        ],
                    );
                    parse_kind(ck, t, &ip, false)?
                }
                Some(_) => {
                    ck.bad(path_of(p, "item"), "item is a type name or a table");
                    return None;
                }
            };
            let (min_items, max_items) = (
                ck.unsigned(s, p, "min_items"),
                ck.unsigned(s, p, "max_items"),
            );
            check_range(ck, p, "items", min_items, max_items);
            Kind::List {
                item: Box::new(item),
                min_items,
                max_items,
                unique: ck.boolean(s, p, "unique").unwrap_or(false),
            }
        }
        "path" => Kind::Path {
            dir: ck.boolean(s, p, "dir").unwrap_or(false),
            must_exist: ck.boolean(s, p, "must_exist").unwrap_or(false),
        },
        "model" => Kind::Model,
        other => {
            let kinds = if top {
                "bool, int, float, string, enum, list, path or model"
            } else {
                "bool, int, float, string, enum, path or model"
            };
            ck.bad(
                path_of(p, "type"),
                format!("type {other:?} must be {kinds}"),
            );
            return None;
        }
    };
    let allowed: &[&str] = match &kind {
        Kind::Bool | Kind::Model => &[],
        Kind::Int { .. } | Kind::Float { .. } => &["min", "max"],
        Kind::String { .. } => &["pattern", "min_len", "max_len"],
        Kind::Enum { .. } => &["values", "labels"],
        Kind::List { .. } => &["item", "min_items", "max_items", "unique"],
        Kind::Path { .. } => &["dir", "must_exist"],
    };
    for param in PARAMS
        .iter()
        .filter(|k| s.contains_key(**k) && !allowed.contains(k))
    {
        ck.bad(
            path_of(p, param),
            format!("{param} does not apply to a {} setting", kind.name()),
        );
    }
    Some(kind)
}

/// The parameters of a kind; each applies to some kinds only.
pub(super) const PARAMS: &[&str] = &[
    "min",
    "max",
    "pattern",
    "min_len",
    "max_len",
    "values",
    "labels",
    "item",
    "min_items",
    "max_items",
    "unique",
    "dir",
    "must_exist",
];

/// Refuses a `min` above its `max`: no value could be valid.
pub(super) fn check_range(
    ck: &mut Ck<'_>,
    p: &[String],
    what: &str,
    min: Option<u32>,
    max: Option<u32>,
) {
    if let (Some(a), Some(b)) = (min, max)
        && a > b
    {
        ck.bad(
            path_of(p, &format!("min_{what}")),
            format!("min_{what} is more than max_{what}"),
        );
    }
}
