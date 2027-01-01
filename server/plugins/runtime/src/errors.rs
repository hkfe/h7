//! A plugin's error values (error codes spec 8.2 and 8.3): the `H7Error`
//! tables that failed calls and `h7:Error` make, `h7:Is`, and the owner
//! rules a raised table must pass.
//!
//! Every table made here is kept in a weak set with the code it was made
//! with, so a raised table can be told from one the plugin wrote or
//! changed itself. A plugin may pass any error it got through unchanged;
//! a table it wrote or recoded with another owner's code is forged and
//! becomes `h7/plugin_code_foreign`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use h7_errors::{Class, ErrorSpec, Fixer, Retry, Severity, Show, codes};
use mlua::{Function, Lua, LuaSerdeExt, MetaMethod, MultiValue, Table, Value};

use crate::bridge::LocalFn;
use crate::error::{INTERNAL, SERVICE_UNDECLARED, bad_argument, thrown};
use crate::faults::Level;
use crate::future::Failure;
use crate::glue::{check_json_size, colon};

/// The weak-keyed set of the error tables made here, each with its code.
const MADE: &str = "h7.errors.made";
/// The one metatable every error table shares.
const META: &str = "h7.errors.meta";

/// One code's keys (error codes spec 6.1): a plugin's `[errors.<name>]`,
/// or a core code's registry entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeSpec {
    /// A short, fixed line.
    pub title: String,
    /// The text, with `{field}` holes.
    pub message: String,
    /// What the person can do now.
    pub next: String,
    /// What the plugin's author must change.
    pub fix: String,
    /// The longer explanation, for `h7 explain`.
    pub doc: String,
    pub class: Class,
    pub severity: Severity,
    pub fixer: Fixer,
    pub retry: Retry,
    pub show: Show,
    /// The names its holes may use. The plugin passes their values in
    /// `vars`.
    pub fields: Vec<String>,
    /// The fields that make two occurrences the same problem.
    pub once: Vec<String>,
    /// Old codes it takes over.
    pub replaces: Vec<String>,
    /// The release that removes it.
    pub deprecated: Option<String>,
}

fn owned(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_string()).collect()
}

impl CodeSpec {
    /// A core code's spec, from the registry.
    pub fn core(spec: &ErrorSpec) -> CodeSpec {
        CodeSpec {
            title: spec.title.to_string(),
            message: spec.message.to_string(),
            next: spec.next.to_string(),
            fix: spec.fix.to_string(),
            doc: spec.doc.to_string(),
            class: spec.class,
            severity: spec.severity,
            fixer: spec.fixer,
            retry: spec.retry,
            show: spec.show,
            fields: owned(spec.fields),
            once: owned(spec.once),
            replaces: owned(spec.replaces),
            deprecated: spec.deprecated.map(String::from),
        }
    }

    /// What a code its plugin does not declare reads as (spec 8.3): class
    /// `plugin`, severity `error`, and its author fixes it.
    pub fn undeclared() -> CodeSpec {
        CodeSpec {
            title: String::new(),
            message: String::new(),
            next: String::new(),
            fix: String::new(),
            doc: String::new(),
            class: Class::Plugin,
            severity: Severity::Error,
            fixer: Fixer::Author,
            retry: Retry::No,
            show: Show::Message,
            fields: Vec::new(),
            once: Vec::new(),
            replaces: Vec::new(),
            deprecated: None,
        }
    }

    /// What an `h7/` code the registry does not know reads as: a bug in
    /// H7.
    fn unknown_core() -> CodeSpec {
        CodeSpec {
            class: Class::H7,
            fixer: Fixer::H7,
            ..CodeSpec::undeclared()
        }
    }
}

/// Finds another plugin's code in the host's code layer (spec 8.4).
pub type Lookup = Arc<dyn Fn(&str) -> Option<Arc<CodeSpec>> + Send + Sync>;

/// The code in the host's code layer that took another plugin's old code
/// over (its `replaces` names it), if one does.
pub type Successor = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Whose a VM's error values are, and the codes its plugin declares.
#[derive(Clone)]
pub struct Setup {
    pub plugin: String,
    pub version: String,
    /// `[errors]`, by the name after the slash.
    pub own: Arc<BTreeMap<String, CodeSpec>>,
    /// Other plugins' codes.
    pub lookup: Option<Lookup>,
    /// Other plugins' renames.
    pub successor: Option<Successor>,
}

/// Sets up the VM's error values and puts `Error` and `Is` on its `h7`.
/// Once per VM, as it is made.
pub fn install(lua: &Lua, h7: &Table, setup: Setup) -> mlua::Result<()> {
    lua.set_app_data(setup);
    h7.raw_set(
        "Error",
        lua.create_function(|lua, (this, code, vars): (Value, Value, Option<Table>)| {
            if !this.is_table() {
                return Err(colon("h7", "Error"));
            }
            let Value::String(code) = code else {
                return Err(bad_argument("h7:Error takes a code such as \"not_found\""));
            };
            error(lua, &code.to_str()?, vars)
        })?,
    )?;
    h7.raw_set(
        "Is",
        lua.create_function(|lua, (this, err, code): (Value, Value, Value)| {
            if !this.is_table() {
                return Err(colon("h7", "Is"));
            }
            let Value::String(code) = code else {
                return Err(bad_argument(
                    "h7:Is takes an error and a code such as \"h7/git_not_repo\"",
                ));
            };
            is(lua, &err, &code.to_str()?)
        })?,
    )?;
    Ok(())
}

fn setup(lua: &Lua) -> Option<Setup> {
    lua.app_data_ref::<Setup>().map(|s| s.clone())
}

/// `owner/name`: owner `[a-z0-9-]+`, name `[a-z0-9_]+`.
pub fn valid_code(code: &str) -> bool {
    match code.split_once('/') {
        Some((owner, name)) => valid_owner(owner) && valid_name(name),
        None => false,
    }
}

fn valid_owner(owner: &str) -> bool {
    !owner.is_empty()
        && (owner.bytes()).all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && (name.bytes()).all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// The keys of `code`: the registry's for an `h7/` code (an old name
/// gives the new code's), the manifest's for the plugin's own, the code
/// layer's for another plugin's.
fn spec_of(lua: &Lua, code: &str) -> Option<CodeSpec> {
    let (owner, name) = code.split_once('/')?;
    if owner == "h7" {
        return h7_errors::global().by_text(code).map(CodeSpec::core);
    }
    let setup = setup(lua)?;
    if owner == setup.plugin {
        return setup.own.get(name).cloned();
    }
    let find = setup.lookup.as_ref()?;
    find(code).map(|s| (*s).clone())
}

/// The keys `code` reads with when nobody declares it.
fn fallback(code: &str) -> CodeSpec {
    if code.starts_with("h7/") {
        CodeSpec::unknown_core()
    } else {
        CodeSpec::undeclared()
    }
}

/// The parts of one error value.
struct Parts<'a> {
    code: &'a str,
    message: String,
    next: String,
    fix: String,
    keys: &'a CodeSpec,
    retry_after_ms: Option<u64>,
    vars: Option<Table>,
}

/// The shared metatable: `tostring(err)` is `code: message`.
fn meta(lua: &Lua) -> mlua::Result<Table> {
    if let Some(meta) = lua.named_registry_value::<Option<Table>>(META)? {
        return Ok(meta);
    }
    let meta = lua.create_table()?;
    meta.raw_set(
        MetaMethod::ToString.name(),
        lua.create_function(|_, t: Table| {
            let code: String = t.raw_get("code")?;
            let message: String = t.raw_get("message")?;
            Ok(format!("{code}: {message}"))
        })?,
    )?;
    meta.set_readonly(true);
    lua.set_named_registry_value(META, &meta)?;
    Ok(meta)
}

fn made(lua: &Lua) -> mlua::Result<Table> {
    if let Some(set) = lua.named_registry_value::<Option<Table>>(MADE)? {
        return Ok(set);
    }
    let set = crate::rt::signal::weak_keys(lua)?;
    lua.set_named_registry_value(MADE, &set)?;
    Ok(set)
}

/// Whether `t` is an error table made here that still has the code it
/// was made with. A plugin that changes a made table's code has written
/// its own.
fn made_with(lua: &Lua, t: &Table, code: &str) -> mlua::Result<bool> {
    let made: Option<String> = made(lua)?.raw_get(t)?;
    Ok(made.as_deref() == Some(code))
}

fn build(lua: &Lua, p: Parts<'_>) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.raw_set("code", p.code)?;
    t.raw_set("message", p.message)?;
    if !p.next.is_empty() {
        t.raw_set("next", p.next)?;
    }
    if !p.fix.is_empty() {
        t.raw_set("fix", p.fix)?;
    }
    t.raw_set("class", p.keys.class.as_str())?;
    t.raw_set("severity", p.keys.severity.as_str())?;
    t.raw_set("fixer", p.keys.fixer.as_str())?;
    t.raw_set("retry", p.keys.retry.as_str())?;
    if let Some(ms) = p.retry_after_ms {
        t.raw_set("retryAfterMs", ms)?;
    }
    if let Some(vars) = p.vars {
        t.raw_set("vars", vars)?;
    }
    t.set_metatable(Some(meta(lua)?))?;
    made(lua)?.raw_set(&t, p.code)?;
    Ok(t)
}

/// The `H7Error` a failed call, a task or a stream hands the plugin: the
/// failure's code, message and next step, classified from its code's
/// keys. A renamed code's `code` is its old name until its alias ends
/// (error codes spec 8.2), so `err.code == "h7/old"` keeps working through
/// 0.6.x; `h7:Is` accepts either name.
pub fn table(lua: &Lua, failure: &Failure) -> mlua::Result<Table> {
    let mut keys = spec_of(lua, &failure.code).unwrap_or_else(|| fallback(&failure.code));
    // The plugin sent the request, so a `caller_fault` code is its
    // author's to fix (error codes spec 6.4); any other keeps its fixer.
    if let Some(setup) = setup(lua) {
        let caller = h7_errors::Caller::Plugin(&setup.plugin);
        let from = format!("plugin:{}", setup.plugin);
        keys.fixer = h7_errors::fixer_for(&failure.code, keys.fixer, caller, &from);
    }
    // A fix whose holes the failure cannot fill is left out.
    let fix = if keys.fix.contains('{') {
        String::new()
    } else {
        keys.fix.clone()
    };
    build(
        lua,
        Parts {
            code: h7_errors::legacy_code(&failure.code),
            message: failure.message.clone(),
            next: failure.next.clone(),
            fix,
            keys: &keys,
            retry_after_ms: None,
            vars: None,
        },
    )
}

/// `h7:Error(code, vars?)`: a new error of the plugin's own code (`no_repo`
/// or `<plugin>/no_repo`), its message, next step and fix filled from
/// `vars`. A field missing from `vars` reads `?`. A code plugin.toml does
/// not declare is still made (spec 8.3), and the plugin log says so once
/// per plugin, code and version.
fn error(lua: &Lua, code: &str, vars: Option<Table>) -> mlua::Result<Table> {
    let Some(setup) = setup(lua) else {
        return Err(thrown(INTERNAL, "h7:Error: this VM has no plugin"));
    };
    let plugin = setup.plugin.as_str();
    let own = match code.split_once('/') {
        None => code,
        Some((owner, rest)) if owner == plugin => rest,
        Some(_) => {
            return Err(bad_argument(format!(
                "error code {code:?} belongs to another owner; use a code of your own, such as \"not_found\""
            )));
        }
    };
    if !valid_name(own) {
        return Err(bad_argument(format!(
            "error code {code:?} must be lowercase letters, digits and _"
        )));
    }
    let full = format!("{plugin}/{own}");
    let values = match &vars {
        None => serde_json::Map::new(),
        Some(vars) => {
            let value = Value::Table(vars.clone());
            check_json_size(&value)?;
            let json: serde_json::Value = lua
                .from_value(value)
                .map_err(|e| bad_argument(format!("error vars: {e}")))?;
            match json {
                serde_json::Value::Object(map) => map,
                _ => serde_json::Map::new(),
            }
        }
    };
    let declared = setup.own.get(own);
    let keys = declared.cloned().unwrap_or_else(|| undeclared_keys(own));
    let message = match declared {
        Some(spec) => fill(&spec.message, &values),
        None => {
            undeclared(lua, &setup, &full);
            match values.get("message") {
                Some(serde_json::Value::String(m)) => fill(m, &values),
                _ => full.clone(),
            }
        }
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let retry_after_ms = (values.get("after_ms"))
        .and_then(serde_json::Value::as_f64)
        .filter(|ms| *ms >= 0.0)
        .map(|ms| ms as u64);
    build(
        lua,
        Parts {
            code: &full,
            message,
            next: fill(&keys.next, &values),
            fix: fill(&keys.fix, &values),
            keys: &keys,
            retry_after_ms,
            vars,
        },
    )
}

/// The keys of an undeclared code: its author fixes it by declaring it,
/// as `h7/plugin_code_undeclared` says.
fn undeclared_keys(name: &str) -> CodeSpec {
    let fix = (h7_errors::global().get(codes::PLUGIN_CODE_UNDECLARED))
        .map_or("add it under [errors.<code>] in plugin.toml", |s| s.fix);
    CodeSpec {
        fix: fix.replace("<code>", name),
        ..CodeSpec::undeclared()
    }
}

/// Says in the plugin log, once per plugin, code and version, that the
/// plugin made a code it does not declare.
fn undeclared(lua: &Lua, setup: &Setup, code: &str) {
    static WARNED: Mutex<BTreeSet<(String, String, String)>> = Mutex::new(BTreeSet::new());
    let key = (
        setup.plugin.clone(),
        setup.version.clone(),
        code.to_string(),
    );
    let first = WARNED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key);
    if first {
        // The old name until the alias goes with it (error codes spec 8.2).
        let line = format!(
            "{}: {code} is not declared; add it under [errors] in plugin.toml",
            h7_errors::legacy_code(codes::PLUGIN_CODE_UNDECLARED.as_str())
        );
        crate::log::write(lua, Level::Warn, &line);
    }
}

/// `template` with each `{name}` replaced by `vars.name`: text as it is,
/// a number or a boolean as written, and `?` when `vars` has no such
/// value. Braces around anything but a name stay as written.
pub fn fill(template: &str, vars: &serde_json::Map<String, serde_json::Value>) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            out.push_str(&rest[open..]);
            return out;
        };
        let name = &after[..close];
        if !valid_name(name) {
            out.push('{');
            rest = after;
            continue;
        }
        match vars.get(name) {
            Some(serde_json::Value::String(s)) => out.push_str(s),
            Some(v @ (serde_json::Value::Number(_) | serde_json::Value::Bool(_))) => {
                out.push_str(&v.to_string());
            }
            _ => out.push('?'),
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    out
}

/// `h7:Is(err, code)`: whether `err` (an error table, or a code) has
/// `code`, or a code that took its name over. Old names resolve to the
/// new code while the alias lasts, so either name matches.
fn is(lua: &Lua, err: &Value, code: &str) -> mlua::Result<bool> {
    let got = match err {
        Value::Table(t) => match t.raw_get::<Value>("code")? {
            Value::String(s) => s.to_str()?.to_string(),
            _ => return Ok(false),
        },
        Value::String(s) => s.to_str()?.to_string(),
        _ => return Ok(false),
    };
    Ok(current(lua, &got) == current(lua, code))
}

/// The code `code` names now: a bare name is the plugin's own; an old
/// name is the code that took it over, H7's, the plugin's own or another
/// plugin's.
fn current(lua: &Lua, code: &str) -> String {
    let setup = setup(lua);
    let full = match &setup {
        Some(s) if !code.contains('/') => format!("{}/{code}", s.plugin),
        _ => code.to_string(),
    };
    if let Some(r) = h7_errors::renamed(&full).filter(|r| r.resolves()) {
        return r.new.as_str().to_string();
    }
    let Some(s) = &setup else { return full };
    let owner = full.split_once('/').map_or("", |(owner, _)| owner);
    if owner == s.plugin {
        let old_of = |old: &String| {
            *old == full || (!old.contains('/') && format!("{}/{old}", s.plugin) == full)
        };
        if let Some((name, _)) = s
            .own
            .iter()
            .find(|(_, spec)| spec.replaces.iter().any(&old_of))
        {
            return format!("{}/{name}", s.plugin);
        }
    } else if owner != "h7"
        && let Some(new) = s.successor.as_ref().and_then(|find| find(&full))
    {
        return new;
    }
    full
}

/// A value the plugin raised, checked against the owner rules (spec
/// 8.3). A table with another owner's code that no call or `h7:Error`
/// made becomes `h7/plugin_code_foreign`, and the plugin log keeps the
/// original. Anything else is returned as it is: passing an error
/// through unchanged is always fine.
pub fn checked(lua: &Lua, err: Value) -> mlua::Result<Value> {
    let Value::Table(t) = &err else {
        return Ok(err);
    };
    let Some(plugin) = setup(lua).map(|s| s.plugin) else {
        return Ok(err);
    };
    let code = match t.raw_get::<Value>("code")? {
        Value::String(s) => s.to_string_lossy(),
        _ => return Ok(err),
    };
    // A table without a valid code is uncoded: `h7/plugin_task_failed`.
    let Some((owner, _)) = code.split_once('/').filter(|_| valid_code(&code)) else {
        return Ok(err);
    };
    if owner == plugin || made_with(lua, t, &code)? {
        return Ok(err);
    }
    let message = match t.raw_get::<Value>("message")? {
        Value::String(s) => s.to_string_lossy(),
        _ => String::new(),
    };
    let foreign = codes::PLUGIN_CODE_FOREIGN;
    crate::log::write(
        lua,
        Level::Error,
        &format!("{foreign}: the plugin raised a table it made itself with {code}: {message}"),
    );
    let next = (h7_errors::global().get(foreign))
        .map(|s| s.next.to_string())
        .unwrap_or_default();
    let failure = Failure {
        code: foreign.to_string(),
        message: format!("{plugin} raised {code}, a code it does not own"),
        next,
    };
    table(lua, &failure).map(Value::Table)
}

/// The `Notices` table: the generated one, whose `Raise` also takes an
/// `H7Error` (spec 8.2): its severity, code, message and next step become
/// the notice's.
pub fn notices_local() -> LocalFn {
    Arc::new(|lua: &Lua, generated: Option<Table>| {
        let Some(generated) = generated else {
            return Err(thrown(
                SERVICE_UNDECLARED,
                "Notices is not declared: add it under [services] in plugin.toml",
            ));
        };
        let table = lua.create_table()?;
        for pair in generated.pairs::<Value, Value>() {
            let (key, value) = pair?;
            table.raw_set(key, value)?;
        }
        let raw: Function = generated.raw_get("Raise")?;
        let raise = lua.create_function(move |lua, args: MultiValue| {
            let mut args: Vec<Value> = args.into_iter().collect();
            if !matches!(args.first(), Some(Value::Table(_))) {
                return Err(colon("Notices", "Raise"));
            }
            if let Some(Value::Table(err)) = args.get(1).cloned()
                && args.len() == 2
            {
                args = raise_args(lua, args[0].clone(), &err)?;
            }
            raw.call::<Value>(MultiValue::from_vec(args))
        })?;
        table.raw_set("Raise", raise)?;
        table.set_readonly(true);
        Ok(table)
    })
}

/// `Notices:Raise`'s four arguments from an error table: its severity
/// (`fatal` is `error`), code, message and next step.
fn raise_args(lua: &Lua, this: Value, err: &Table) -> mlua::Result<Vec<Value>> {
    let text = |key: &str| -> mlua::Result<String> {
        Ok(match err.raw_get::<Value>(key)? {
            Value::String(s) => s.to_string_lossy(),
            _ => String::new(),
        })
    };
    let level = match text("severity")?.as_str() {
        "info" => "info",
        "warn" => "warn",
        _ => "error",
    };
    let code = text("code")?;
    if code.is_empty() {
        return Err(bad_argument(
            "Notices:Raise takes an error value with a code, or level, code, message and next",
        ));
    }
    Ok(vec![
        this,
        Value::String(lua.create_string(level)?),
        Value::String(lua.create_string(&code)?),
        Value::String(lua.create_string(text("message")?)?),
        Value::String(lua.create_string(text("next")?)?),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_var_fills_as_a_question_mark() {
        let mut vars = serde_json::Map::new();
        vars.insert("folder".into(), "/home/me".into());
        vars.insert("n".into(), 3.into());
        assert_eq!(fill("{folder}: {n} of {total}", &vars), "/home/me: 3 of ?");
        assert_eq!(fill("{} and {Not} stay", &vars), "{} and {Not} stay");
        assert_eq!(fill("open {", &vars), "open {");
    }

    #[test]
    fn codes_have_an_owner_and_a_name() {
        assert!(valid_code("h7/too_many") && valid_code("my-plugin/bad_2"));
        assert!(!valid_code("h7/") && !valid_code("/x") && !valid_code("Demo/x"));
        assert!(!valid_code("src/init.luau") && !valid_code("plain"));
    }
}
