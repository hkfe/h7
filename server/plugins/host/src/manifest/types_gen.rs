//! Per-plugin types (spec 8.1, 8.2, 12.2): what `h7 plugin check` writes
//! under `<home>/types/plugins/<name>/` for luau-lsp and the type check.
//!
//! - `settings.d.luau`: `SettingValues` (each declared setting's type) and
//!   the keys each `Settings` getter reads (`BoolSettingKey`, ...).
//! - `stores.d.luau`: `Store_<name>`, the value type of each declared
//!   store, for `Storage:GetStore` and `Storage:GetRecord`.
//! - `deps.d.luau`: `Exports_<dep>` for each dependency that declares
//!   `[exports]`, from its `src/exports.luau` with the types renamed
//!   ([`exports_types`]).
//!
//! A file is written only when it declares something. The files are
//! generated, never checked in, and never part of the plugin folder.
//!
//! `h7 plugin types <dir>` writes one file instead, into the plugin folder
//! (plugin API v3 16.2): `types/plugin.d.luau` ([`plugin_file`]), with the
//! same settings, stores and dependency exports, plus the hook points the
//! plugin declares and its error codes, which type `h7:Error`'s `code`.
//! Editors load it beside H7's shipped types; `h7 plugin check` writes it
//! again when the folder has one.

mod exports;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};

use h7_errors::codes;
use h7_services_api::registry;
use h7_services_api::rt::HookInfo;
use toml::{Table, Value};

use crate::manifest::doc::Doc;
use crate::manifest::parse::valid_name;
use crate::manifest::problem::{Problem, Severity};
use crate::manifest::settings::{Kind, Setting};
use crate::manifest::{Manifest, StoreType as ManifestStoreType};

pub use exports::exports_types;

/// The generated files, by name.
pub const FILES: [&str; 3] = ["settings.d.luau", "stores.d.luau", "deps.d.luau"];

/// The one file `h7 plugin types` writes, by path in the plugin folder.
pub const PLUGIN_FILE: &str = "types/plugin.d.luau";

/// What the types are made from: a plugin's name, settings, stores and
/// dependencies.
#[derive(Debug, Clone)]
pub struct TypesInput {
    pub name: String,
    /// In file order.
    pub settings: Vec<Setting>,
    pub stores: BTreeMap<String, StoreDecl>,
    /// The dependencies' names (optional ones too).
    pub dependencies: Vec<String>,
    /// The optional ones among them.
    pub optional: BTreeSet<String>,
    /// The hook points it declares (`[hooks.<key>]`), by schema key.
    pub hooks: Vec<String>,
    /// Its error codes (`[errors.<name>]`), by name.
    pub errors: Vec<String>,
}

/// A declared store (`[storage.stores.<name>]`): the parts the types need.
#[derive(Debug, Clone)]
pub struct StoreDecl {
    /// `global`, `folder` or `thread`.
    pub scope: String,
    pub version: u32,
    /// One value per target.
    pub record: bool,
    pub schema: StoreType,
}

/// A store's value type: `"string"`, `"number"`, `"boolean"` or `"any"`,
/// with `[]` for a list and `?` for optional, or a table of them. The same
/// shape as schema 3's `Store::schema` (M2.1).
#[derive(Debug, Clone, PartialEq)]
pub enum StoreType {
    Atom {
        base: String,
        list: bool,
        optional: bool,
    },
    Table(BTreeMap<String, StoreType>),
}

/// One generated file.
#[derive(Debug, Clone, PartialEq)]
pub struct TypeFile {
    /// One of [`FILES`].
    pub name: &'static str,
    pub text: String,
}

impl TypesInput {
    /// Reads the parts the types need from a schema-3 `plugin.toml`.
    ///
    /// A stand-in until the schema-3 parser (M2.1) gives a `Manifest` with
    /// stores: it reads only `name`, `[settings.*]`, `[storage.stores.*]`
    /// and `[dependencies]`, and of the manifest check does only the plugin
    /// and dependency names (they become paths) and the store names (they
    /// become type names).
    // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
    pub fn from_toml(text: &str, file: &str) -> Result<TypesInput, String> {
        let doc = Doc::parse(text, file).map_err(|e| e.message)?;
        let t = &doc.table;
        let name = t
            .get("name")
            .and_then(Value::as_str)
            // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
            .ok_or("the manifest has no name")?
            .to_string();
        if !valid_name(&name) {
            // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
            return Err(format!("{name:?} is not a plugin name"));
        }
        let mut settings = Vec::new();
        if let Some(declared) = t.get("settings").and_then(Value::as_table) {
            let mut keys: Vec<&String> = declared.keys().collect();
            keys.sort_by_key(|k| doc.offset(&["settings".to_string(), (*k).clone()]));
            for key in keys {
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                let s = declared[key].as_table().ok_or("a setting is a table")?;
                settings.push(setting(key, s)?);
            }
        }
        let mut stores = BTreeMap::new();
        let declared = t
            .get("storage")
            .and_then(|s| s.get("stores"))
            .and_then(Value::as_table);
        let mut types: BTreeMap<String, &String> = BTreeMap::new();
        for (key, s) in declared.into_iter().flatten() {
            if !store_name(key) {
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                return Err(format!(
                    "store {key:?} is not a store name (letters, digits, _ and -, starting with a letter)"
                ));
            }
            if let Some(other) = types.insert(ident(key), key) {
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                return Err(format!(
                    "stores {other:?} and {key:?} both give the type Store_{}",
                    ident(key)
                ));
            }
            // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
            let s = s.as_table().ok_or("a store is a table")?;
            // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
            let schema = store_type(s.get("schema").ok_or("a store needs a schema")?)?;
            let flag = |k: &str| s.get(k).and_then(Value::as_bool).unwrap_or(false);
            let store = StoreDecl {
                scope: s
                    .get("scope")
                    .and_then(Value::as_str)
                    .unwrap_or("global")
                    .to_string(),
                version: s.get("version").and_then(Value::as_integer).unwrap_or(1) as u32,
                record: flag("record"),
                schema,
            };
            stores.insert(key.clone(), store);
        }
        let declared = t.get("dependencies").and_then(Value::as_table);
        let dependencies: Vec<String> = declared
            .map(|d| d.keys().cloned().collect())
            .unwrap_or_default();
        let optional = declared
            .into_iter()
            .flatten()
            .filter(|(_, v)| v.get("optional").and_then(Value::as_bool) == Some(true))
            .map(|(k, _)| k.clone())
            .collect();
        if let Some(bad) = dependencies.iter().find(|d| !valid_name(d)) {
            // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
            return Err(format!("dependency {bad:?} is not a plugin name"));
        }
        // Sorted, as a parsed manifest's maps are; `x-` keys declare nothing.
        let keys = |table: &str| -> Vec<String> {
            let mut keys: Vec<String> = t
                .get(table)
                .and_then(Value::as_table)
                .map(|d| d.keys().filter(|k| !k.starts_with("x-")).cloned().collect())
                .unwrap_or_default();
            keys.sort();
            keys
        };
        Ok(TypesInput {
            name,
            settings,
            stores,
            dependencies,
            optional,
            hooks: keys("hooks"),
            errors: keys("errors"),
        })
    }

    /// The parts the types need from a parsed manifest.
    pub fn from_manifest(m: &Manifest) -> TypesInput {
        let stores = m
            .storage
            .iter()
            .flat_map(|s| &s.stores)
            .map(|(name, s)| {
                let store = StoreDecl {
                    scope: s.scope.clone(),
                    version: s.version,
                    record: s.record,
                    schema: from_manifest_type(&s.schema),
                };
                (name.clone(), store)
            })
            .collect();
        TypesInput {
            name: m.name.clone(),
            settings: m.settings.clone(),
            stores,
            dependencies: m.dependencies.keys().cloned().collect(),
            optional: (m.dependencies.iter())
                .filter(|(_, d)| d.optional)
                .map(|(k, _)| k.clone())
                .collect(),
            hooks: m.hooks.keys().cloned().collect(),
            errors: m.errors.keys().cloned().collect(),
        }
    }
}

fn from_manifest_type(t: &ManifestStoreType) -> StoreType {
    match t {
        ManifestStoreType::Atom {
            base,
            list,
            optional,
        } => StoreType::Atom {
            base: base.clone(),
            list: *list,
            optional: *optional,
        },
        ManifestStoreType::Table(fields) => StoreType::Table(
            fields
                .iter()
                .map(|(k, v)| (k.clone(), from_manifest_type(v)))
                .collect(),
        ),
    }
}

/// A setting with the kind the types need; the rest is left blank.
// h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
fn setting(key: &str, s: &Table) -> Result<Setting, String> {
    Ok(Setting {
        key: key.to_string(),
        kind: kind(s)?,
        default: s.get("default").cloned(),
        optional: s.get("optional").and_then(Value::as_bool).unwrap_or(false),
        title: s
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or(key)
            .to_string(),
        help: s.get("help").and_then(Value::as_str).map(str::to_string),
        group: None,
        advanced: false,
        secret: s.get("secret").and_then(Value::as_bool).unwrap_or(false),
        reload: false,
        folder: false,
        thread: false,
        loosens: None,
        deprecated: None,
        renamed_from: None,
        hosts: Vec::new(),
    })
}

// h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
fn kind(s: &Table) -> Result<Kind, String> {
    let ty = s
        .get("type")
        .and_then(Value::as_str)
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        .ok_or("a setting needs a type")?;
    Ok(match ty {
        "bool" => Kind::Bool,
        "int" => Kind::Int {
            min: None,
            max: None,
        },
        "float" => Kind::Float {
            min: None,
            max: None,
        },
        "string" => Kind::String {
            pattern: None,
            min_len: None,
            max_len: None,
        },
        "enum" => Kind::Enum {
            values: s
                .get("values")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect(),
            labels: Vec::new(),
        },
        "list" => {
            let item = match s.get("item") {
                Some(Value::String(ty)) => {
                    let mut t = Table::new();
                    t.insert("type".into(), Value::String(ty.clone()));
                    kind(&t)?
                }
                Some(Value::Table(t)) => kind(t)?,
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                _ => return Err("a list needs an item type".into()),
            };
            Kind::List {
                item: Box::new(item),
                min_items: None,
                max_items: None,
                unique: false,
            }
        }
        "path" => Kind::Path {
            dir: false,
            must_exist: false,
        },
        "model" => Kind::Model,
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        other => return Err(format!("{other:?} is not a setting type")),
    })
}

/// The atoms a store type is made of.
const STORE_ATOMS: [&str; 4] = ["string", "number", "boolean", "any"];

// h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
fn store_type(v: &Value) -> Result<StoreType, String> {
    match v {
        Value::String(text) => {
            let (rest, optional) = match text.strip_suffix('?') {
                Some(rest) => (rest, true),
                None => (text.as_str(), false),
            };
            let (base, list) = match rest.strip_suffix("[]") {
                Some(base) => (base, true),
                None => (rest, false),
            };
            if !STORE_ATOMS.contains(&base) {
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                return Err(format!(
                    "{text:?} is not a store type (string, number, boolean or any, with [] or ?)"
                ));
            }
            Ok(StoreType::Atom {
                base: base.to_string(),
                list,
                optional,
            })
        }
        Value::Table(t) => t
            .iter()
            .filter(|(k, _)| !k.starts_with("x-"))
            .map(|(k, v)| Ok((k.clone(), store_type(v)?)))
            // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
            .collect::<Result<_, String>>()
            .map(StoreType::Table),
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        _ => Err("a store type is text or a table".into()),
    }
}

/// A store name: letters, digits, `_` and `-`, starting with a letter.
fn store_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// The types of `input`; `exports` gives a dependency's `src/exports.luau`
/// text, `None` when it declares no `[exports]`, or why its types cannot
/// be read. That reason is a warning (`h7/exports_types`) and the
/// dependency gets no type; so is a file that is not only types, and one
/// whose type names clash with an earlier dependency's.
pub fn generate(
    input: &TypesInput,
    // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
    exports: &dyn Fn(&str) -> Result<Option<String>, String>,
) -> (Vec<TypeFile>, Vec<Problem>) {
    let mut files = Vec::new();
    let mut problems = Vec::new();
    if !input.settings.is_empty() {
        files.push(TypeFile {
            name: FILES[0],
            text: format!(
                "{}{}",
                header(&input.name, "plugin.toml"),
                settings_body(input)
            ),
        });
    }
    if !input.stores.is_empty() {
        files.push(TypeFile {
            name: FILES[1],
            text: format!(
                "{}{}",
                header(&input.name, "plugin.toml"),
                stores_body(input)
            ),
        });
    }
    let deps = deps_body(input, exports, &mut problems);
    if !deps.is_empty() {
        files.push(TypeFile {
            name: FILES[2],
            text: format!(
                "{}{deps}",
                header(
                    &input.name,
                    "plugin.toml and its dependencies' src/exports.luau"
                )
            ),
        });
    }
    (files, problems)
}

/// Each dependency's exports types, renamed, one after the other; empty
/// when none has any. Why one is left out goes into `problems`.
fn deps_body(
    input: &TypesInput,
    // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
    exports: &dyn Fn(&str) -> Result<Option<String>, String>,
    problems: &mut Vec<Problem>,
) -> String {
    let mut deps = String::new();
    let mut taken: BTreeMap<String, &String> = BTreeMap::new();
    for dep in &input.dependencies {
        let warn = |why: String| {
            Problem::core(&input.name, codes::CHECK_EXPORTS_TYPES, why)
                .with_level(Severity::Warn)
                .with_key(vec!["dependencies".into(), dep.clone()])
        };
        let src = match exports(dep) {
            Ok(Some(src)) => src,
            Ok(None) => continue,
            Err(why) => {
                problems.push(warn(format!(
                    "{dep} {why}, so there is no type Exports_{}",
                    ident(dep)
                )));
                continue;
            }
        };
        let (text, names) = match exports::renamed(dep, &src) {
            Ok(found) => found,
            Err(why) => {
                problems.push(warn(format!("{dep}'s src/exports.luau: {why}")));
                continue;
            }
        };
        if let Some((name, other)) = names
            .iter()
            .find_map(|n| taken.get(n).map(|other| (n, *other)))
        {
            problems.push(warn(format!(
                "{dep}'s src/exports.luau gives the type {name}, as {other}'s does, so it is left out"
            )));
            continue;
        }
        taken.extend(names.into_iter().map(|n| (n, dep)));
        let _ = write!(deps, "\n-- {dep}: src/exports.luau\n{text}");
    }
    deps
}

/// [`generate`], reading each dependency's `plugin.toml` and
/// `src/exports.luau` from the folder `find` gives for it. A dependency
/// that is not installed is a warning unless it is optional.
pub fn generate_with(
    input: &TypesInput,
    find: &dyn Fn(&str) -> Option<PathBuf>,
) -> (Vec<TypeFile>, Vec<Problem>) {
    generate(input, &|dep| read_exports(input, find, dep))
}

/// Dependency `dep`'s `src/exports.luau`, from the folder `find` gives for
/// it: `None` when it declares no `[exports]` or is optional and missing.
fn read_exports(
    input: &TypesInput,
    find: &dyn Fn(&str) -> Option<PathBuf>,
    dep: &str,
    // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
) -> Result<Option<String>, String> {
    let Some(dir) = find(dep) else {
        return if input.optional.contains(dep) {
            Ok(None)
        } else {
            // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
            Err("is not installed".into())
        };
    };
    let manifest = std::fs::read_to_string(dir.join("plugin.toml"))
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        .map_err(|e| format!("has no readable plugin.toml ({e})"))?;
    let manifest: Table =
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        toml::from_str(&manifest).map_err(|_| "has a plugin.toml that does not parse")?;
    if !manifest.contains_key("exports") {
        return Ok(None);
    }
    std::fs::read_to_string(dir.join("src").join("exports.luau"))
        .map(Some)
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        .map_err(|e| format!("declares [exports] but has no readable src/exports.luau ({e})"))
}

/// The text of [`PLUGIN_FILE`]: the settings, stores and dependency
/// exports of [`generate`], then the hook points the plugin declares and
/// its error codes, which also type `h7:Error`. `exports` and the
/// warnings are as [`generate`]'s.
pub fn plugin_file(
    input: &TypesInput,
    // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
    exports: &dyn Fn(&str) -> Result<Option<String>, String>,
) -> (String, Vec<Problem>) {
    let mut problems = Vec::new();
    let mut out = format!(
        "--!strict\n-- Generated by `h7 plugin types` from {}'s plugin.toml and its\n\
         -- dependencies' src/exports.luau. Do not edit: `h7 plugin check` writes\n\
         -- it again.\n",
        input.name
    );
    if !input.settings.is_empty() {
        out.push_str(&settings_body(input));
    }
    if !input.stores.is_empty() {
        out.push_str(&stores_body(input));
    }
    out.push_str(&deps_body(input, exports, &mut problems));
    out.push_str(&hooks_body(input));
    out.push_str(&errors_body(input));
    (out, problems)
}

/// [`plugin_file`], reading each dependency as [`generate_with`] does.
pub fn plugin_file_with(
    input: &TypesInput,
    find: &dyn Fn(&str) -> Option<PathBuf>,
) -> (String, Vec<Problem>) {
    plugin_file(input, &|dep| read_exports(input, find, dep))
}

/// Writes `text` to [`PLUGIN_FILE`] in the plugin folder `dir`: the path.
/// Refuses a `types` or a `types/plugin.d.luau` that is a link, so
/// nothing is written outside `dir`.
pub fn write_plugin_file(dir: &Path, text: &str) -> io::Result<PathBuf> {
    let types = dir.join("types");
    match std::fs::symlink_metadata(&types) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
            // h7-lint: allow(plain-error) io::Result API, InvalidInput names the folder
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a plain folder", types.display()),
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => std::fs::create_dir(&types)?,
        Err(e) => return Err(e),
    }
    let path = types.join("plugin.d.luau");
    refuse_link(&path)?;
    std::fs::write(&path, text)?;
    Ok(path)
}

/// Fails when `path` is there and is not a plain file, such as a link:
/// writing it would write where the link points. A missing file is fine.
pub fn refuse_link(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
            // h7-lint: allow(plain-error) io::Result API, InvalidInput names the file
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a plain file", path.display()),
            ))
        }
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Reads the plugin folder `dir`, generates its types and writes them
/// ([`write`]): the folder they are in, and the warnings.
pub fn generate_dir(
    home: &Path,
    dir: &Path,
    find: &dyn Fn(&str) -> Option<PathBuf>,
) -> io::Result<(PathBuf, Vec<Problem>)> {
    let file = dir.join("plugin.toml");
    let text = std::fs::read_to_string(&file)?;
    let input = TypesInput::from_toml(&text, &file.to_string_lossy())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let (files, problems) = generate_with(&input, find);
    Ok((write(home, &input.name, &files)?, problems))
}

/// Writes `files` into `<home>/types/plugins/<plugin>/`, removing the
/// generated files it no longer has; other files there stay. The folder.
/// Refuses a `plugin` that is not a plugin name (`../x` is a path).
pub fn write(home: &Path, plugin: &str, files: &[TypeFile]) -> io::Result<PathBuf> {
    if !valid_name(plugin) {
        // h7-lint: allow(plain-error) ported 0.5 writer: io::Result API, InvalidInput names the bad plugin
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{plugin:?} is not a plugin name"),
        ));
    }
    let dir = home.join("types").join("plugins").join(plugin);
    std::fs::create_dir_all(&dir)?;
    for name in FILES {
        let path = dir.join(name);
        match files.iter().find(|f| f.name == name) {
            Some(f) => std::fs::write(&path, &f.text)?,
            None => match std::fs::remove_file(&path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            },
        }
    }
    Ok(dir)
}

fn header(plugin: &str, from: &str) -> String {
    format!("--!strict\n-- Generated by `h7 plugin check` from {plugin}'s {from}. Do not edit.\n")
}

/// A plugin or store name as part of a Luau name: `-` becomes `_`.
pub(crate) fn ident(name: &str) -> String {
    name.replace('-', "_")
}

const KEYWORDS: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in", "local",
    "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
];

/// A table type's field: the name, or `["name"]` when it is not a Luau
/// name (`last-run`, `2fa`, a keyword).
fn field(name: &str) -> String {
    let mut chars = name.chars();
    let is_name = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !KEYWORDS.contains(&name);
    if is_name {
        name.to_string()
    } else {
        format!("[{name:?}]")
    }
}

/// One line of doc comment text.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The Luau type a setting's value reads as.
fn kind_type(kind: &Kind) -> String {
    match kind {
        Kind::Bool => "boolean".into(),
        Kind::Int { .. } | Kind::Float { .. } => "number".into(),
        Kind::Enum { values, .. } if !values.is_empty() => values
            .iter()
            .map(|v| format!("{v:?}"))
            .collect::<Vec<_>>()
            .join(" | "),
        // Every item comes as its text (Settings:List reads { string }).
        Kind::List { .. } => "{ string }".into(),
        _ => "string".into(),
    }
}

fn settings_body(input: &TypesInput) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "\n--- {}'s settings by key, as their getters read them. Secret settings\n--- are left out: they are read with Secrets:Get.\nexport type SettingValues = {{",
        input.name
    );
    let read = || input.settings.iter().filter(|s| !s.secret);
    for s in read() {
        let doc = match &s.help {
            Some(help) => format!("{}: {}", one_line(&s.title), one_line(help)),
            None => one_line(&s.title),
        };
        let mut ty = kind_type(&s.kind);
        // Only a setting that needs a Maybe getter can read nil; any
        // other gives its value or the default.
        if s.needs_maybe() {
            ty = if ty.contains(" | ") {
                format!("({ty})?")
            } else {
                format!("{ty}?")
            };
        }
        let _ = writeln!(out, "\t--- {doc}\n\t{}: {ty},", field(&s.key));
    }
    out.push_str("}\n\n--- The keys each Settings getter reads (never: none). A Maybe getter\n--- reads every key of its kind; the plain one only those with a value.\n");
    for g in [
        "Bool",
        "MaybeBool",
        "Number",
        "MaybeNumber",
        "String",
        "MaybeString",
        "List",
        "MaybeList",
    ] {
        let maybe = g.starts_with("Maybe");
        let base = g.strip_prefix("Maybe").unwrap_or(g);
        let keys: Vec<String> = read()
            .filter(|s| s.kind.getter() == base && (maybe || !s.needs_maybe()))
            .map(|s| format!("{:?}", s.key))
            .collect();
        let keys = if keys.is_empty() {
            "never".into()
        } else {
            keys.join(" | ")
        };
        let _ = writeln!(out, "export type {g}SettingKey = {keys}");
    }
    out
}

fn stores_body(input: &TypesInput) -> String {
    let mut out = String::new();
    for (name, store) in &input.stores {
        let ty = format!("Store_{}", ident(name));
        let (holds, wrapper, getter) = if store.record {
            let per = match store.scope.as_str() {
                "thread" => "one value per thread",
                "folder" => "one value per folder",
                _ => "one value",
            };
            (per, "Record", "GetRecord")
        } else {
            ("keyed values", "Store", "GetStore")
        };
        let _ = writeln!(
            out,
            "\n--- Store {name:?} ({} scope, version {}): {holds}.\n---   local {}: {wrapper}<{ty}> = Storage:{getter}({name:?})\nexport type {ty} = {}",
            store.scope,
            store.version,
            ident(name),
            store_luau(&store.schema, 0)
        );
    }
    out
}

/// A store type as Luau; a table spans lines, indented by `depth` tabs.
fn store_luau(t: &StoreType, depth: usize) -> String {
    match t {
        StoreType::Atom {
            base,
            list,
            optional,
        } => {
            let mut s = base.clone();
            if *list {
                s = format!("{{ {s} }}");
            }
            if *optional {
                s.push('?');
            }
            s
        }
        StoreType::Table(fields) => {
            let pad = "\t".repeat(depth + 1);
            let mut s = String::from("{\n");
            for (k, v) in fields {
                let _ = writeln!(s, "{pad}{}: {},", field(k), store_luau(v, depth + 1));
            }
            s.push_str(&"\t".repeat(depth));
            s.push('}');
            s
        }
    }
}

/// `tool_check` as a Luau name part: `ToolCheck`.
fn camel(key: &str) -> String {
    key.split(['_', '.'])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_ascii_uppercase().to_string() + c.as_str())
                .unwrap_or_default()
        })
        .collect()
}

/// The hook points the plugin declares: their names, and for each the
/// handler type `Hooks:On` takes, from the schema's input and verdict
/// types. A key the schema has no point for is left out (the manifest
/// check names it).
fn hooks_body(input: &TypesInput) -> String {
    let points: Vec<&HookInfo> = (input.hooks.iter())
        .filter_map(|key| registry::HOOKS.iter().find(|h| h.key == key.as_str()))
        .collect();
    if points.is_empty() {
        return String::new();
    }
    let names: Vec<String> = points.iter().map(|h| format!("{:?}", h.name)).collect();
    let mut out = format!(
        "\n--- The hook points plugin.toml [hooks] declares.\nexport type PluginHookPoint = {}\n",
        names.join(" | ")
    );
    for h in points {
        let service = camel(h.service);
        let message = h.input.rsplit('.').next().unwrap_or(h.input);
        let _ = writeln!(
            out,
            "\n--- A {} handler, for Hooks:On({:?}, ...). It may answer {}.\nexport type Hook_{} = (input: {service}{message}) -> {service}{}Verdict",
            h.name,
            h.name,
            h.verdicts.join(", "),
            ident(h.key),
            camel(h.key)
        );
    }
    out
}

/// The plugin's error codes, by name and as `<plugin>/<name>`, and the
/// `h7` global whose `Error` takes only them (`never` with none).
fn errors_body(input: &TypesInput) -> String {
    let codes: Vec<String> = (input.errors.iter())
        .flat_map(|e| [format!("{e:?}"), format!("\"{}/{e}\"", input.name)])
        .collect();
    let codes = if codes.is_empty() {
        "never".to_string()
    } else {
        codes.join(" | ")
    };
    format!(
        "\n--- {name}'s error codes, from plugin.toml [errors]: what h7:Error takes.\n\
         export type PluginErrorCode = {codes}\n\n\
         --- The h7 global, whose Error takes only {name}'s own codes.\n\
         declare extern type PluginH7 extends H7 with\n\
         \tfunction Error(self, code: PluginErrorCode, vars: {{ [string]: any }}?): H7Error\n\
         end\n\n\
         declare h7: PluginH7\n",
        name = input.name
    )
}
