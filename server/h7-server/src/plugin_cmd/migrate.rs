//! `h7-server plugin migrate [dir]`: moves a plugin API 2 folder
//! (`schema = 3`) to plugin API 3 (`schema = 4`, contract spec 7.7). It
//! rewrites plugin.toml in place, line by line, so comments and layout
//! stay:
//!
//! - `schema = 4`;
//! - `[h7] min` to 0.6.0, the first H7 with plugin API 3, when it is older
//!   or missing;
//! - each `[services]` range to one its schema version meets, so local
//!   services (`ui`, `input`...) become `^3.0`;
//! - a listed scope plugin API 3 does not have is dropped;
//! - `scopes` gains each scope the code's static calls need
//!   (`manifest::scopes_to_add`), and a service the calls need but
//!   `[services]` leaves out is added;
//! - each `[errors.<code>]` takes plugin API 3's keys (error codes spec
//!   8.1): `level` becomes `severity`, `help` becomes `next` and `fix`, the
//!   holes become `fields`, and `title`, `class = "plugin"`, `fixer =
//!   "author"` and `retry = "no"` are added. The report lists each code,
//!   so the author can pick a better class.
//!
//! A 0.5 service with no plugin API 3 service is left as it is, and the
//! report says to remove it and its calls. A second run changes nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use h7_plugins_host::manifest;
use h7_services_api::registry;
use semver::{Version, VersionReq};
use toml::Value;

use super::PluginCmdError;

/// The first H7 with plugin API 3: the `[h7] min` a migrated plugin gets.
pub const API3_SINCE: Version = Version::new(0, 6, 0);

/// What `migrate` did to one folder.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Migrated {
    pub dir: PathBuf,
    /// Each change, in plain words.
    pub changed: Vec<String>,
    /// What the author still has to do by hand.
    pub todo: Vec<String>,
}

/// Migrates the plugin folder `dir` and writes its plugin.toml when
/// anything changed.
pub fn migrate(dir: &Path) -> Result<Migrated, PluginCmdError> {
    let path = dir.join("plugin.toml");
    let before = fs::read_to_string(&path).map_err(|e| PluginCmdError::read(&path, e))?;
    let refuse = |why: String| PluginCmdError::Migrate {
        dir: dir.to_path_buf(),
        why,
    };
    let table = before
        .parse::<toml::Table>()
        .map_err(|e| refuse(format!("plugin.toml is not valid TOML: {e}")))?;
    let schema = table.get("schema").and_then(Value::as_integer).unwrap_or(1);
    if !(3..=4).contains(&schema) {
        return Err(refuse(format!(
            "plugin.toml is schema {schema}; migrate moves schema 3 to schema 4"
        )));
    }
    let mut out = Migrated {
        dir: dir.to_path_buf(),
        ..Migrated::default()
    };
    // First the schema, the floor and the ranges; then, with a manifest
    // that reads as plugin API 3, the scopes its code calls for.
    let mut text = Edit::new(&before).apply(&BTreeMap::new(), &mut out);
    text = errors_to_api3(&text, &mut out);
    match manifest::parse(&text, "plugin.toml") {
        Ok(m) => {
            let add = manifest::scopes_to_add(dir, &m);
            if !add.is_empty() {
                text = Edit::new(&text).apply(&add, &mut out);
            }
        }
        Err(problems) => {
            for p in problems {
                note(&mut out.todo, p.to_string());
            }
        }
    }
    if text != before {
        // An edit that breaks the TOML is never written.
        if let Err(e) = text.parse::<toml::Table>() {
            return Err(refuse(format!(
                "the edit would not be valid TOML, so plugin.toml is left as it was; \
                 migrate it by hand: {e}"
            )));
        }
        fs::write(&path, &text).map_err(|e| PluginCmdError::write(&path, e))?;
    }
    Ok(out)
}

/// Adds `line` to `list` unless it is there.
fn note(list: &mut Vec<String>, line: String) {
    if !list.contains(&line) {
        list.push(line);
    }
}

/// plugin.toml as lines, edited in place.
struct Edit {
    lines: Vec<String>,
    eol: &'static str,
    /// Whether the file ends with a line ending.
    trailing: bool,
}

/// One `[services]` entry as found: its key, the range it asks for and
/// the scopes it lists.
struct Found {
    key: String,
    range: Option<String>,
    scopes: Option<Vec<String>>,
}

/// What one `[services]` entry becomes: a new range, a new scope list.
/// Each part's change, in plain words, goes to `changed` only once its
/// line is edited.
struct Plan {
    range: Option<String>,
    range_said: Vec<String>,
    scopes: Option<Vec<String>>,
    scopes_said: Vec<String>,
}

impl Edit {
    fn new(text: &str) -> Edit {
        Edit {
            lines: text.lines().map(String::from).collect(),
            eol: if text.contains("\r\n") { "\r\n" } else { "\n" },
            trailing: text.ends_with('\n'),
        }
    }

    /// Rewrites the schema, `[h7] min` and `[services]`, adding the
    /// scopes in `add` (by service key), and returns the text.
    fn apply(mut self, add: &BTreeMap<String, BTreeSet<String>>, out: &mut Migrated) -> String {
        let mut table = String::new();
        let mut first_header = None;
        let mut h7_at = None;
        // A top-level `h7 = { ... }` or `h7.min = ...` in place of `[h7]`.
        let mut h7_key = false;
        let mut min_seen = false;
        let mut services_end = None;
        let mut declared: BTreeSet<String> = BTreeSet::new();
        // A `[services.<key>]` table: its version line and its scopes line.
        let mut sub: Option<(String, Option<usize>, Option<usize>)> = None;
        let mut inserts: Vec<(usize, Vec<String>)> = Vec::new();
        for i in 0..self.lines.len() {
            if let Some(name) = header(&self.lines[i]) {
                if let Some(done) = sub.take() {
                    self.finish_sub(done, i, add, out, &mut inserts);
                }
                if first_header.is_none() {
                    first_header = Some(i);
                }
                if name == "h7" {
                    h7_at = Some(i);
                }
                if name == "services" {
                    services_end = Some(i + 1);
                }
                if let Some(key) = name.strip_prefix("services.") {
                    declared.insert(key.to_string());
                    sub = Some((key.to_string(), None, None));
                }
                table = name;
                continue;
            }
            let Some((key, value)) = entry(&self.lines[i]) else {
                // A value over several lines: its key is still known, so
                // nothing adds it a second time.
                let Some(key) = line_key(&self.lines[i]) else {
                    continue;
                };
                match table.as_str() {
                    "" if key == "h7" => {
                        h7_key = true;
                        by_hand(out, "[h7]");
                    }
                    "services" => {
                        declared.insert(key.clone());
                        if !key.starts_with("x-") {
                            by_hand(out, &key);
                        }
                    }
                    t if t.starts_with("services.") => {
                        if let Some((_, version, scopes)) = sub.as_mut() {
                            match key.as_str() {
                                "version" => *version = Some(i),
                                "scopes" => *scopes = Some(i),
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
                continue;
            };
            match table.as_str() {
                "" if key == "schema" && value.as_integer() == Some(3) => {
                    if let Some(line) = replace_value(&self.lines[i], "schema", "4") {
                        self.lines[i] = line;
                        out.changed
                            .push("schema = 4: the plugin is plugin API 3".into());
                    }
                }
                "" if key == "h7" => {
                    h7_key = true;
                    if let Some(old) = value.get("min").and_then(Value::as_str) {
                        min_seen = true;
                        self.raise_min(i, old, out);
                    }
                }
                "h7" if key == "min" => {
                    min_seen = true;
                    let old = value.as_str().unwrap_or_default().to_string();
                    self.raise_min(i, &old, out);
                }
                "services" => {
                    declared.insert(key.clone());
                    services_end = Some(i + 1);
                    self.inline_service(i, key, &value, add, out);
                }
                t if t.starts_with("services.") => {
                    if let Some((_, version, scopes)) = sub.as_mut() {
                        match key.as_str() {
                            "version" => *version = Some(i),
                            "scopes" => *scopes = Some(i),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        let end = self.lines.len();
        if let Some(done) = sub.take() {
            self.finish_sub(done, end, add, out, &mut inserts);
        }
        // `[h7] min` when the manifest has none.
        let min = format!("min = \"{}\"", since());
        match h7_at {
            Some(at) if !min_seen => {
                inserts.push((at + 1, vec![min]));
                out.changed.push(format!("[h7] min = \"{}\"", since()));
            }
            Some(_) => {}
            // `h7` is a key here, and a second `[h7]` would not read.
            None if h7_key => {
                if !min_seen {
                    note(
                        &mut out.todo,
                        format!("[h7]: add min = \"{}\" by hand", since()),
                    );
                }
            }
            None => {
                let at = first_header.unwrap_or(end);
                inserts.push((at, vec!["[h7]".into(), min, String::new()]));
                out.changed.push(format!("[h7] min = \"{}\"", since()));
            }
        }
        // A service the code calls with a scope, which `[services]` leaves
        // out.
        let mut missing = Vec::new();
        for (key, scopes) in add.iter().filter(|(k, _)| !declared.contains(*k)) {
            let Some(grant) = registry::grant(key) else {
                continue;
            };
            let list: Vec<String> = scopes.iter().cloned().collect();
            missing.push(format!(
                "{key} = {{ version = \"^{}.0\", scopes = {} }}",
                grant.version.0,
                render(&list)
            ));
            out.changed
                .push(format!("{key}: added, with scopes {}", render(&list)));
        }
        if !missing.is_empty() {
            match services_end {
                Some(at) => inserts.push((at, missing)),
                None => {
                    let mut lines = vec![String::new(), "[services]".to_string()];
                    lines.extend(missing);
                    inserts.push((end, lines));
                }
            }
        }
        // Later lines first, so the earlier indexes still hold.
        inserts.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        for (at, lines) in inserts {
            let at = at.min(self.lines.len());
            for line in lines.into_iter().rev() {
                self.lines.insert(at, line);
            }
        }
        let mut text = self.lines.join(self.eol);
        if self.trailing {
            text.push_str(self.eol);
        }
        text
    }

    /// `<key> = "<range>"` or `<key> = { version = ..., scopes = [...] }`
    /// on line `i` of `[services]`.
    fn inline_service(
        &mut self,
        i: usize,
        key: String,
        value: &Value,
        add: &BTreeMap<String, BTreeSet<String>>,
        out: &mut Migrated,
    ) {
        let found = match value {
            Value::String(range) => Found {
                key,
                range: Some(range.clone()),
                scopes: None,
            },
            Value::Table(d) => Found {
                key,
                range: d.get("version").and_then(Value::as_str).map(String::from),
                scopes: d.get("scopes").and_then(Value::as_array).map(|list| {
                    list.iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect()
                }),
            },
            _ => return,
        };
        let Some(plan) = plan(&found, add.get(&found.key), out) else {
            return;
        };
        if plan.range.is_none() && plan.scopes.is_none() {
            return;
        }
        let line = self.lines[i].clone();
        let range = found.range.clone().unwrap_or_default();
        let new_range = plan.range.clone().unwrap_or_else(|| range.clone());
        let edited = line.find('=').and_then(|eq| match value {
            Value::String(_) => match &plan.scopes {
                Some(scopes) => {
                    let table = format!(
                        "{{ version = \"{new_range}\", scopes = {} }}",
                        render(scopes)
                    );
                    replace_span(&line, eq, &range, &table)
                }
                None => replace_literal(&line, eq, &range, &new_range),
            },
            // A dotted key (`git.version = ...`) has no `version` after
            // its `=`, so it is left to the author.
            _ => {
                let mut line = line.clone();
                if plan.range.is_some() {
                    let at = key_at(&line, eq + 1, "version")?;
                    line = replace_literal(&line, at, &range, &new_range)?;
                }
                if let Some(scopes) = &plan.scopes {
                    line = set_scopes(&line, eq + 1, &new_range, scopes)?;
                }
                Some(line)
            }
        });
        match edited {
            Some(edited) => {
                self.lines[i] = edited;
                out.changed.extend(plan.range_said);
                out.changed.extend(plan.scopes_said);
            }
            None => by_hand(out, &found.key),
        }
    }

    /// Sets the `[h7] min` literal `old` on line `i` to 0.6.0 when it is
    /// older.
    fn raise_min(&mut self, i: usize, old: &str, out: &mut Migrated) {
        let older =
            Version::parse(old).is_ok_and(|v| manifest::cmp_release(&v, &API3_SINCE).is_lt());
        if !older {
            return;
        }
        match replace_literal(&self.lines[i], 0, old, &since()) {
            Some(line) => {
                self.lines[i] = line;
                out.changed
                    .push(format!("[h7] min = \"{}\" (was \"{old}\")", since()));
            }
            None => by_hand(out, "[h7]"),
        }
    }

    /// The end of a `[services.<key>]` table, before line `end`: its
    /// version and scopes lines.
    fn finish_sub(
        &mut self,
        (key, version, scopes): (String, Option<usize>, Option<usize>),
        end: usize,
        add: &BTreeMap<String, BTreeSet<String>>,
        out: &mut Migrated,
        inserts: &mut Vec<(usize, Vec<String>)>,
    ) {
        let value = |at: Option<usize>| at.and_then(|i| entry(&self.lines[i])).map(|(_, v)| v);
        let found = Found {
            key,
            range: value(version).and_then(|v| v.as_str().map(String::from)),
            scopes: value(scopes).and_then(|v| {
                v.as_array().map(|list| {
                    list.iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect()
                })
            }),
        };
        let Some(plan) = plan(&found, add.get(&found.key), out) else {
            return;
        };
        if let (Some(new), Some(old), Some(i)) = (&plan.range, &found.range, version) {
            match replace_literal(&self.lines[i], 0, old, new) {
                Some(line) => {
                    self.lines[i] = line;
                    out.changed.extend(plan.range_said);
                }
                None => by_hand(out, &found.key),
            }
        }
        let Some(list) = &plan.scopes else {
            return;
        };
        let at = match scopes {
            // A list over several lines is not edited, and a second
            // `scopes` would not read.
            Some(_) if found.scopes.is_none() => {
                note(
                    &mut out.todo,
                    format!(
                        "{}: set scopes to include {} by hand; migrate does not edit a list \
                         over several lines",
                        found.key,
                        render(list)
                    ),
                );
                return;
            }
            Some(i) => match brackets(&self.lines[i], 0, &render(list)) {
                Some(line) => {
                    self.lines[i] = line;
                    None
                }
                None => {
                    by_hand(out, &found.key);
                    return;
                }
            },
            None => Some(version.map_or(end, |v| v + 1)),
        };
        if let Some(at) = at {
            inserts.push((at, vec![format!("scopes = {}", render(list))]));
        }
        out.changed.extend(plan.scopes_said);
    }
}

/// What the entry `found` becomes, noting each change and what is left
/// to do in `out`. `None` for a key that is no plugin API 3 service.
fn plan(found: &Found, add: Option<&BTreeSet<String>>, out: &mut Migrated) -> Option<Plan> {
    let key = found.key.as_str();
    // `x-` keys are free and declare nothing.
    if key.starts_with("x-") {
        return None;
    }
    let Some(grant) = registry::grant(key) else {
        note(
            &mut out.todo,
            format!(
                "{key}: a 0.5 service with no plugin API 3 service; remove it from [services] \
                 and its calls from the code"
            ),
        );
        return None;
    };
    let (major, minor, patch) = grant.version;
    let have = Version::new(major.into(), minor.into(), patch.into());
    let range = found.range.clone().unwrap_or_default();
    let meets = VersionReq::parse(&range).is_ok_and(|req| req.matches(&have));
    let new_range = (!meets && !range.is_empty()).then(|| format!("^{major}.0"));
    let mut range_said = Vec::new();
    if let Some(new) = &new_range {
        range_said.push(format!(
            "{key}: \"{range}\" is now \"{new}\" ({key} {have})"
        ));
        if !grant.local {
            note(
                &mut out.todo,
                format!(
                    "{key}: \"{range}\" asked for the 0.5 {key}, whose calls differ from {key} \
                     {have}; h7-server plugin check names any call that does not resolve"
                ),
            );
        }
    }
    let listed = found.scopes.clone().unwrap_or_default();
    let mut scopes: Vec<String> = Vec::new();
    let mut scopes_said = Vec::new();
    for s in &listed {
        if grant.scope(s).is_some() {
            if !scopes.contains(s) {
                scopes.push(s.clone());
            }
        } else {
            scopes_said.push(format!(
                "{key}: dropped scope {s:?}, which {key} {have} does not have"
            ));
        }
    }
    let mut added = Vec::new();
    for s in add.into_iter().flatten() {
        if !scopes.contains(s) {
            scopes.push(s.clone());
            added.push(s.clone());
        }
    }
    if !added.is_empty() {
        scopes_said.push(format!(
            "{key}: scopes {} added, for the calls the code makes",
            render(&added)
        ));
    }
    let scopes = (scopes != listed).then_some(scopes);
    Some(Plan {
        range: new_range,
        range_said,
        scopes,
        scopes_said,
    })
}

/// The `[errors.<code>]` tables of `text` with plugin API 3's keys (error
/// codes spec 8.1). A table already in those keys is left as it is, and
/// so is an inline `[errors]` entry, which the report lists.
// The loop runs one past the last line to close the last table, and
// writes lines back by index.
#[allow(clippy::needless_range_loop)]
fn errors_to_api3(text: &str, out: &mut Migrated) -> String {
    let Ok(table) = text.parse::<toml::Table>() else {
        return text.to_string();
    };
    let Some(errors) = table.get("errors").and_then(Value::as_table) else {
        return text.to_string();
    };
    let mut edit = Edit::new(text);
    let mut inserts: Vec<(usize, Vec<String>)> = Vec::new();
    // The `[errors.<code>]` table open now: its code, its keys, the line
    // after its last key, and the `fix` line its `help` gives.
    let mut open: Option<(String, &toml::Table, usize, Option<String>)> = None;
    let mut tables = BTreeSet::new();
    let mut touched = false;
    let n = edit.lines.len();
    for i in 0..=n {
        let head = if i < n {
            header(&edit.lines[i])
        } else {
            Some(String::new())
        };
        if let Some(name) = head {
            if let Some((code, e, end, fix)) = open.take() {
                finish_error(&code, e, end, fix, &mut inserts, out);
            }
            if let Some(code) = name.strip_prefix("errors.")
                && !code.starts_with("x-")
                && let Some(e) = errors.get(code).and_then(Value::as_table)
            {
                tables.insert(code.to_string());
                open = Some((code.to_string(), e, i + 1, None));
            }
            continue;
        }
        let Some((code, e, end, fix)) = open.as_mut() else {
            continue;
        };
        let line = edit.lines[i].clone();
        let t = line.trim_start();
        if !t.is_empty() && !t.starts_with('#') {
            *end = i + 1;
        }
        let Some(key) = line_key(&line) else {
            continue;
        };
        let renamed = match key.as_str() {
            "level" if !e.contains_key("severity") => rename_key(&line, "level", "severity"),
            "help" if !e.contains_key("next") && entry(&line).is_some() => {
                rename_key(&line, "help", "next")
            }
            "level" | "help" => {
                by_hand(out, &format!("[errors.{code}] {key}"));
                continue;
            }
            _ => continue,
        };
        let Some(renamed) = renamed else {
            by_hand(out, &format!("[errors.{code}] {key}"));
            continue;
        };
        edit.lines[i] = renamed;
        touched = true;
        if key == "help" {
            if !e.contains_key("fix") {
                *fix = rename_key(&line, "help", "fix");
            }
            out.changed
                .push(format!("[errors.{code}] help is next and fix"));
        } else {
            out.changed
                .push(format!("[errors.{code}] level is severity"));
        }
    }
    for code in errors.keys() {
        if !code.starts_with("x-") && !tables.contains(code) {
            note(
                &mut out.todo,
                format!(
                    "[errors] {code}: write it as an [errors.{code}] table with plugin API 3's keys"
                ),
            );
        }
    }
    if inserts.is_empty() && !touched {
        return text.to_string();
    }
    // Later lines first, so the earlier indexes still hold.
    inserts.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    for (at, lines) in inserts {
        let at = at.min(edit.lines.len());
        for line in lines.into_iter().rev() {
            edit.lines.insert(at, line);
        }
    }
    let mut text = edit.lines.join(edit.eol);
    if edit.trailing {
        text.push_str(edit.eol);
    }
    text
}

/// The keys an API 2 `[errors.<code>]` table lacks in plugin API 3, put
/// after its last key: `fix` (its `help`), `title` (the message's first
/// sentence), the holes as `fields`, and `class`, `fixer` and `retry`
/// with values that are valid and safe. A table with `class` and neither
/// `level` nor `help` is already API 3's.
fn finish_error(
    code: &str,
    e: &toml::Table,
    end: usize,
    fix: Option<String>,
    inserts: &mut Vec<(usize, Vec<String>)>,
    out: &mut Migrated,
) {
    if e.contains_key("class") && !e.contains_key("level") && !e.contains_key("help") {
        return;
    }
    let text = |key: &str| e.get(key).and_then(Value::as_str).unwrap_or_default();
    let (message, help) = (text("message"), text("help"));
    let mut add: Vec<String> = fix.into_iter().collect();
    if !e.contains_key("title") && !message.is_empty() {
        let title = Value::String(manifest::first_sentence(message));
        add.push(format!("title = {title}"));
    }
    if !e.contains_key("fields") {
        let fields = manifest::api2_error(manifest::Severity::Error, message, help).fields;
        if !fields.is_empty() {
            add.push(format!("fields = {}", render(&fields)));
        }
    }
    // API 2's level was error unless it said otherwise.
    if !e.contains_key("severity") && !e.contains_key("level") {
        add.push("severity = \"error\"".to_string());
    }
    for (key, value) in [("class", "plugin"), ("fixer", "author"), ("retry", "no")] {
        if !e.contains_key(key) {
            add.push(format!("{key} = \"{value}\""));
        }
    }
    if help.is_empty() && !e.contains_key("fix") {
        note(
            &mut out.todo,
            format!("[errors.{code}]: add fix, what the plugin's author must change"),
        );
    }
    if !add.is_empty() {
        inserts.push((end, add));
    }
    out.changed.push(format!(
        "[errors.{code}]: class = \"plugin\", fixed by its author; pick a better class if one fits"
    ));
}

/// `line` with its key `old` renamed to `new`, its value and any comment
/// kept.
fn rename_key(line: &str, old: &str, new: &str) -> Option<String> {
    let end = key_at(line, 0, old)?;
    let start = end - old.len();
    Some(format!("{}{new}{}", &line[..start], &line[end..]))
}

/// Notes that `key` is left to the author: migrate could not read or
/// edit its line.
fn by_hand(out: &mut Migrated, key: &str) {
    note(
        &mut out.todo,
        format!("{key}: rewrite it by hand; migrate could not read the line"),
    );
}

fn since() -> String {
    API3_SINCE.to_string()
}

/// A scope list as TOML: `["read", "write"]`.
fn render(list: &[String]) -> String {
    let items: Vec<String> = list.iter().map(|s| format!("\"{s}\"")).collect();
    format!("[{}]", items.join(", "))
}

/// The table a header line opens, by its dotted name (`services.git`);
/// `[[...]]` array tables are none this edits.
fn header(line: &str) -> Option<String> {
    let t = line.trim_start();
    if t.starts_with("[[") {
        return Some("[[".into());
    }
    let rest = t.strip_prefix('[')?;
    let end = rest.find(']')?;
    let parts: Vec<&str> = rest[..end]
        .split('.')
        .map(|p| p.trim().trim_matches('"'))
        .collect();
    Some(parts.join("."))
}

/// The key and value of a `key = value` line; `None` for anything else
/// (a comment, a blank line, a value that runs over several lines).
fn entry(line: &str) -> Option<(String, Value)> {
    let table = line.parse::<toml::Table>().ok()?;
    let mut items = table.into_iter();
    let first = items.next()?;
    items.next().is_none().then_some(first)
}

/// The key of a `key = ...` line, read even when its value runs over
/// several lines: the first part of a dotted key, without quotes.
fn line_key(line: &str) -> Option<String> {
    let (key, _) = line.split_once('=')?;
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let keyish = key.chars().all(|c| word(c) || " \t.\"'".contains(c));
    if !keyish || key.matches('"').count() % 2 == 1 || key.matches('\'').count() % 2 == 1 {
        return None;
    }
    let first = key.split('.').next()?.trim().trim_matches(['"', '\'']);
    (!first.is_empty()).then(|| first.to_string())
}

/// `line` with the value of the bare `key = <value>` set to `value`,
/// any comment after it kept.
fn replace_value(line: &str, key: &str, value: &str) -> Option<String> {
    let at = key_at(line, 0, key)?;
    let eq = at + line[at..].find('=')?;
    let rest = &line[eq + 1..];
    let start = eq + 1 + (rest.len() - rest.trim_start().len());
    let len = line[start..]
        .find(|c: char| c.is_whitespace() || c == '#')
        .unwrap_or(line.len() - start);
    Some(format!("{}{value}{}", &line[..start], &line[start + len..]))
}

/// `line` with the string literal `old` (in `"` or `'`), at or after
/// `from`, set to `"new"`.
fn replace_literal(line: &str, from: usize, old: &str, new: &str) -> Option<String> {
    replace_span(line, from, old, &format!("\"{new}\""))
}

/// `line` with the string literal `old` (in `"` or `'`), at or after
/// `from`, replaced by the text `with`.
fn replace_span(line: &str, from: usize, old: &str, with: &str) -> Option<String> {
    for q in ['"', '\''] {
        let lit = format!("{q}{old}{q}");
        if let Some(at) = line.get(from..).and_then(|rest| rest.find(&lit)) {
            let at = from + at;
            return Some(format!("{}{with}{}", &line[..at], &line[at + lit.len()..]));
        }
    }
    None
}

/// The byte just past the key `key` in `line`, at or after `from`: a
/// whole word followed by `=`.
fn key_at(line: &str, from: usize, key: &str) -> Option<usize> {
    let mut start = from;
    loop {
        let at = start + line.get(start..)?.find(key)?;
        let end = at + key.len();
        let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
        let whole = !line[..at].chars().next_back().is_some_and(word);
        if whole && line[end..].trim_start().starts_with('=') {
            return Some(end);
        }
        start = end;
    }
}

/// `line` with the `[...]` after `from` set to `list`.
fn brackets(line: &str, from: usize, list: &str) -> Option<String> {
    let open = from + line.get(from..)?.find('[')?;
    let close = open + line[open..].find(']')?;
    Some(format!("{}{list}{}", &line[..open], &line[close + 1..]))
}

/// An inline table on `line` (its `{` after `from`) with `scopes` set to
/// `list`: the list replaced, or put after the version.
fn set_scopes(line: &str, from: usize, range: &str, list: &[String]) -> Option<String> {
    if let Some(at) = key_at(line, from, "scopes") {
        return brackets(line, at, &render(list));
    }
    let at = key_at(line, from, "version")?;
    for q in ['"', '\''] {
        let lit = format!("{q}{range}{q}");
        if let Some(pos) = line[at..].find(&lit) {
            let end = at + pos + lit.len();
            return Some(format!(
                "{}, scopes = {}{}",
                &line[..end],
                render(list),
                &line[end..]
            ));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]
    use super::*;

    fn edited(text: &str, add: &[(&str, &[&str])]) -> (String, Migrated) {
        let add: BTreeMap<String, BTreeSet<String>> = add
            .iter()
            .map(|(k, v)| (k.to_string(), v.iter().map(ToString::to_string).collect()))
            .collect();
        let mut out = Migrated::default();
        let text = Edit::new(text).apply(&add, &mut out);
        (text, out)
    }

    #[test]
    fn the_schema_the_floor_and_local_ranges_move_and_comments_stay() {
        let text = "schema = 3 # the API\nname = \"p\"\nversion = \"1.0.0\"\n\
                    description = \"d\"\n\n[services]\n# for the panel\nui = \"^2.0\"\n\
                    input = { version = \"^2.0\", why = \"a command\" } # bound\n";
        let (text, out) = edited(text, &[]);
        assert_eq!(
            text,
            "schema = 4 # the API\nname = \"p\"\nversion = \"1.0.0\"\n\
             description = \"d\"\n\n[h7]\nmin = \"0.6.0\"\n\n[services]\n# for the panel\n\
             ui = \"^3.0\"\ninput = { version = \"^3.0\", why = \"a command\" } # bound\n"
        );
        assert!(out.todo.is_empty(), "{:?}", out.todo);
    }

    #[test]
    fn an_old_floor_rises_and_a_newer_one_stays() {
        let (text, _) = edited("schema = 3\n[h7]\nmin = \"0.5.2\"\n", &[]);
        assert_eq!(text, "schema = 4\n[h7]\nmin = \"0.6.0\"\n");
        let (text, _) = edited("schema = 3\n[h7]\nmin = \"0.6.1\"\n", &[]);
        assert_eq!(text, "schema = 4\n[h7]\nmin = \"0.6.1\"\n");
        let (text, _) = edited("schema = 3\n[h7]\n", &[]);
        assert_eq!(text, "schema = 4\n[h7]\nmin = \"0.6.0\"\n");
    }

    #[test]
    fn scopes_the_calls_need_are_added_in_each_form() {
        let text = "schema = 4\n[h7]\nmin = \"0.6.0\"\n[services]\nnotices = \"^1.0\"\n\
                    git = { version = \"^1.0\", why = \"w\" }\n\
                    files = { version = \"^1.0\", scopes = [\"read\"] }\n\
                    [services.exec]\nversion = \"^1.0\"\n";
        let add = [
            ("notices", &["raise"][..]),
            ("git", &["write"][..]),
            ("files", &["write"][..]),
            ("threads", &["create"][..]),
        ];
        let (text, out) = edited(text, &add);
        assert!(
            text.contains("notices = { version = \"^1.0\", scopes = [\"raise\"] }\n"),
            "{text}"
        );
        assert!(
            text.contains("git = { version = \"^1.0\", scopes = [\"write\"], why = \"w\" }\n"),
            "{text}"
        );
        assert!(
            text.contains("files = { version = \"^1.0\", scopes = [\"read\", \"write\"] }\n"),
            "{text}"
        );
        assert!(
            text.contains("threads = { version = \"^1.0\", scopes = [\"create\"] }"),
            "{text}"
        );
        assert!(out.changed.iter().any(|c| c.starts_with("threads: added")));
        // Nothing to add twice.
        let (again, more) = edited(&text, &add);
        assert_eq!(again, text);
        assert!(
            !more.changed.iter().any(|c| c.contains("added")),
            "{more:?}"
        );
    }

    #[test]
    fn a_0_5_service_is_left_and_listed() {
        let text = "schema = 3\n[h7]\nmin = \"0.6.0\"\n[services]\nsessions = \"^2.0\"\n";
        let (text, out) = edited(text, &[]);
        assert!(text.contains("sessions = \"^2.0\""), "{text}");
        assert!(
            out.todo
                .iter()
                .any(|t| t.starts_with("sessions: a 0.5 service")),
            "{:?}",
            out.todo
        );
    }

    #[test]
    fn a_0_5_range_of_a_schema_service_moves_and_says_the_calls_differ() {
        let text = "schema = 3\n[h7]\nmin = \"0.6.0\"\n[services]\nstorage = \"^2.0\"\n";
        let (text, out) = edited(text, &[]);
        assert!(text.contains("storage = \"^1.0\""), "{text}");
        assert!(
            out.todo.iter().any(|t| t.starts_with("storage: \"^2.0\"")),
            "{:?}",
            out.todo
        );
    }

    #[test]
    fn a_scopes_list_over_several_lines_is_left_and_listed() {
        let text = "schema = 4\n[h7]\nmin = \"0.6.0\"\n[services.git]\nversion = \"^1.0\"\n\
                    scopes = [\n  \"read\",\n]\n";
        let (after, out) = edited(text, &[("git", &["write"][..])]);
        assert_eq!(after, text);
        assert!(after.parse::<toml::Table>().is_ok());
        assert!(out.changed.is_empty(), "{:?}", out.changed);
        assert!(
            out.todo.iter().any(|t| t.starts_with("git: set scopes")),
            "{:?}",
            out.todo
        );
    }

    #[test]
    fn an_h7_key_is_the_h7_table() {
        let (text, _) = edited("schema = 3\nh7 = { min = \"0.5.0\" }\n", &[]);
        assert_eq!(text, "schema = 4\nh7 = { min = \"0.6.0\" }\n");
        let (text, _) = edited("schema = 3\nh7.min = \"0.5.0\"\n", &[]);
        assert_eq!(text, "schema = 4\nh7.min = \"0.6.0\"\n");
        let (text, out) = edited("schema = 3\nh7 = {}\n", &[]);
        assert_eq!(text, "schema = 4\nh7 = {}\n");
        assert!(
            out.todo.iter().any(|t| t.starts_with("[h7]: add min")),
            "{:?}",
            out.todo
        );
    }

    #[test]
    fn api_2_errors_take_plugin_api_3_keys_with_the_default_class() {
        let text = "schema = 4\nname = \"git-sync\"\n\n[errors.no_remote]\nlevel = \"warn\" # loud\n\
                    message = \"No remote named {remote}. The push was skipped.\"\n\
                    help = \"add the remote with git remote add\"\n\n[errors.x-note]\nlevel = 1\n";
        let mut out = Migrated::default();
        let after = errors_to_api3(text, &mut out);
        assert_eq!(
            after,
            "schema = 4\nname = \"git-sync\"\n\n[errors.no_remote]\nseverity = \"warn\" # loud\n\
             message = \"No remote named {remote}. The push was skipped.\"\n\
             next = \"add the remote with git remote add\"\n\
             fix = \"add the remote with git remote add\"\n\
             title = \"No remote named {remote}\"\nfields = [\"remote\"]\n\
             class = \"plugin\"\nfixer = \"author\"\nretry = \"no\"\n\n\
             [errors.x-note]\nlevel = 1\n"
        );
        assert!(
            out.changed
                .iter()
                .any(|c| c.starts_with("[errors.no_remote]: class")),
            "{:?}",
            out.changed
        );
        assert!(out.todo.is_empty(), "{:?}", out.todo);
        // A second run changes nothing.
        let mut again = Migrated::default();
        assert_eq!(errors_to_api3(&after, &mut again), after);
        assert!(again.changed.is_empty(), "{:?}", again.changed);
    }

    #[test]
    fn a_dotted_service_key_is_left_and_not_reported_as_changed() {
        let text = "schema = 4\n[h7]\nmin = \"0.6.0\"\n[services]\ngit.version = \"^2.0\"\n";
        let (after, out) = edited(text, &[]);
        assert_eq!(after, text);
        assert!(
            !out.changed.iter().any(|c| c.starts_with("git:")),
            "{:?}",
            out.changed
        );
        assert!(
            out.todo
                .iter()
                .any(|t| t.starts_with("git: rewrite it by hand")),
            "{:?}",
            out.todo
        );
    }
}
