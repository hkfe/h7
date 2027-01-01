//! A plugin's error values (error codes spec 8.2 and 8.3): `h7:Error`,
//! `h7:Is`, the class keys a failed call's error carries, and the owner
//! rules a raised table must pass.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use h7_errors::{Class, Fixer, Retry, Severity};
use h7_plugins_runtime::errors::{self, CodeSpec, Setup};
use h7_plugins_runtime::faults::Level;
use h7_plugins_runtime::future::Failure;
use h7_plugins_runtime::rt::{Budgets, Entry, Language, Print, Vm, VmConfig};
use mlua::{Table, Value};

type Lines = Arc<Mutex<Vec<(Level, String)>>>;

/// `git`'s `no_repo`, as its plugin.toml declares it.
fn no_repo() -> CodeSpec {
    CodeSpec {
        title: "Not a git repository".into(),
        message: "{folder} is not inside a git repository".into(),
        next: "open a chat in a folder inside a repository".into(),
        fix: "check {folder} before calling Git:Status".into(),
        class: Class::Input,
        severity: Severity::Warn,
        fixer: Fixer::Person,
        retry: Retry::No,
        fields: vec!["folder".into()],
        replaces: vec!["not_repo".into()],
        ..CodeSpec::undeclared()
    }
}

/// A VM for plugin `plugin` that declares `no_repo`; its log lines.
fn vm(plugin: &str) -> (Vm, Lines) {
    let lines: Lines = Arc::default();
    let seen = Arc::clone(&lines);
    let print: Print = Arc::new(move |level: Level, text: &str| {
        seen.lock().unwrap().push((level, text.to_string()));
    });
    let own: BTreeMap<String, CodeSpec> = [("no_repo".to_string(), no_repo())].into();
    let setup = Setup {
        plugin: plugin.to_string(),
        version: "1.0.0".into(),
        own: Arc::new(own),
        lookup: None,
        // Dependency `dep` renamed `old` to `new`.
        successor: Some(Arc::new(|code: &str| {
            (code == "dep/old").then(|| "dep/new".to_string())
        })),
    };
    let language: Language =
        Arc::new(move |lua: &mlua::Lua, h7: &Table| errors::install(lua, h7, setup.clone()));
    let config = VmConfig::new(Budgets::default())
        .with_language(language)
        .with_print(print);
    (Vm::new(plugin, config).unwrap(), lines)
}

fn eval<R: mlua::FromLuaMulti>(vm: &mut Vm, code: &str) -> R {
    vm.run(Entry::Event, |lua| lua.load(code).eval::<R>())
        .unwrap()
}

#[test]
fn h7_error_fills_vars_and_class() {
    let (mut vm, _) = vm("git");
    let (code, message, class, fixer, fix): (String, String, String, String, String) = eval(
        &mut vm,
        "local e = h7:Error('no_repo', { folder = '/home/me' }) \
         return e.code, e.message, e.class, e.fixer, e.fix",
    );
    assert_eq!(code, "git/no_repo");
    assert_eq!(message, "/home/me is not inside a git repository");
    assert_eq!((class.as_str(), fixer.as_str()), ("input", "person"));
    assert_eq!(fix, "check /home/me before calling Git:Status");
    let (severity, retry, next): (String, String, String) = eval(
        &mut vm,
        "local e = h7:Error('git/no_repo', { folder = 'x' }) return e.severity, e.retry, e.next",
    );
    assert_eq!(
        (severity.as_str(), retry.as_str(), next.as_str()),
        ("warn", "no", "open a chat in a folder inside a repository")
    );
    // tostring gives the code and the message.
    let text: String = eval(
        &mut vm,
        "return tostring(h7:Error('no_repo', { folder = 'f' }))",
    );
    assert_eq!(text, "git/no_repo: f is not inside a git repository");
}

#[test]
fn a_missing_var_renders_as_a_question_mark() {
    let (mut vm, _) = vm("git");
    let message: String = eval(&mut vm, "return h7:Error('no_repo').message");
    assert_eq!(message, "? is not inside a git repository");
}

#[test]
fn another_owners_code_is_refused() {
    let (mut vm, _) = vm("git");
    let err = vm
        .run(Entry::Event, |lua| {
            lua.load("return h7:Error('h7/git_failed')").eval::<Value>()
        })
        .unwrap_err();
    assert!(err.to_string().contains("h7/bad_argument"), "{err}");
}

#[test]
fn h7_is_follows_a_rename() {
    let (mut vm, _) = vm("git");
    // h7/task_failed was renamed to h7/plugin_task_failed: either name
    // matches either.
    let (old_new, new_old, other): (bool, bool, bool) = eval(
        &mut vm,
        "local e = { code = 'h7/task_failed', message = 'x' } \
         return h7:Is(e, 'h7/plugin_task_failed'), \
                h7:Is({ code = 'h7/plugin_task_failed' }, 'h7/task_failed'), \
                h7:Is(e, 'h7/git_failed')",
    );
    assert!(old_new && new_old && !other);
    // A plugin code that replaced an old one of its own; a bare name is
    // the plugin's.
    let (own, bare, not_err): (bool, bool, bool) = eval(
        &mut vm,
        "return h7:Is({ code = 'git/not_repo' }, 'no_repo'), \
                h7:Is(h7:Error('no_repo'), 'git/no_repo'), \
                h7:Is(42, 'no_repo')",
    );
    assert!(own && bare && !not_err);
    // Another plugin's rename, from the code layer.
    let (dep_old_new, dep_new_old, dep_other): (bool, bool, bool) = eval(
        &mut vm,
        "return h7:Is({ code = 'dep/new' }, 'dep/old'), \
                h7:Is({ code = 'dep/old' }, 'dep/new'), \
                h7:Is({ code = 'dep/other' }, 'dep/old')",
    );
    assert!(dep_old_new && dep_new_old && !dep_other);
}

#[test]
fn an_undeclared_code_warns_once_for_many_calls() {
    let (mut vm, lines) = vm("undeclared-once");
    let (code, class, fixer, severity): (String, String, String, String) = eval(
        &mut vm,
        "local e for _ = 1, 5 do e = h7:Error('nope', { message = 'it broke' }) end \
         return e.code, e.class, e.fixer, e.severity",
    );
    assert_eq!(code, "undeclared-once/nope");
    assert_eq!(
        (class.as_str(), fixer.as_str(), severity.as_str()),
        ("plugin", "author", "error")
    );
    let warned: Vec<String> = (lines.lock().unwrap().iter())
        .filter(|(_, l)| l.contains("undeclared-once/nope"))
        .map(|(_, l)| l.clone())
        .collect();
    assert_eq!(warned.len(), 1, "{warned:?}");
    assert!(warned[0].starts_with("h7/undeclared_code: "), "{warned:?}");
    // Its author fixes it by declaring it.
    let fix: String = eval(&mut vm, "return h7:Error('nope').fix");
    assert_eq!(fix, "add it under [errors.nope] in plugin.toml");
}

#[test]
fn a_failed_calls_error_is_classified() {
    let (mut vm, _) = vm("git");
    let (class, fixer, next): (String, String, Option<String>) = vm
        .run(Entry::Event, |lua| {
            let failure = Failure {
                code: "h7/git_not_repo".into(),
                message: "/tmp is not a repository".into(),
                next: String::new(),
            };
            let t = errors::table(lua, &failure)?;
            Ok((t.get("class")?, t.get("fixer")?, t.get("next")?))
        })
        .unwrap();
    let spec = h7_errors::global().by_text("h7/git_not_repo").unwrap();
    assert_eq!(class, spec.class.as_str());
    assert_eq!(fixer, spec.fixer.as_str());
    assert_eq!(next, None);
}

/// The fixer of a failed call's error, as plugin `git` reads it.
fn fixer_of(code: &str) -> String {
    let (mut vm, _) = vm("git");
    vm.run(Entry::Event, |lua| {
        let failure = Failure {
            code: code.into(),
            message: "Git:Status: folder is a number".into(),
            next: String::new(),
        };
        errors::table(lua, &failure)?.get::<String>("fixer")
    })
    .unwrap()
}

/// A plugin's `Git:Status` with a bad argument: the request was wrong, so
/// its author fixes it (error codes spec 6.4).
#[test]
fn a_plugins_bad_argument_is_its_authors_to_fix() {
    assert!(
        h7_errors::global()
            .by_text("h7/bad_argument")
            .unwrap()
            .caller_fault
    );
    assert_eq!(fixer_of("h7/bad_argument"), "author");
}

/// Codes the person decides or can fix stay with the person when a
/// plugin's call ends in them.
#[test]
fn consent_and_a_missing_repo_stay_the_persons() {
    assert_eq!(fixer_of("h7/consent_needed"), "person");
    assert_eq!(fixer_of("h7/git_not_repo"), "person");
}

/// A denial reaches the plugin with its class (plugin API v3 spec 7.3),
/// and the code, message and `tostring` a 3.0 plugin reads are unchanged.
#[test]
fn a_denied_calls_error_keeps_its_shape_and_gains_its_class() {
    let (mut vm, _) = vm("git");
    let (code, message, class, retry, text): (String, String, String, String, String) = vm
        .run(Entry::Event, |lua| {
            let failure = Failure {
                code: "h7/denied".into(),
                message: "the grant does not allow git.push".into(),
                next: String::new(),
            };
            let t = errors::table(lua, &failure)?;
            let tostring: mlua::Function = lua.globals().get("tostring")?;
            let text: String = tostring.call(t.clone())?;
            Ok((
                t.get("code")?,
                t.get("message")?,
                t.get("class")?,
                t.get("retry")?,
                text,
            ))
        })
        .unwrap();
    assert_eq!(code, "h7/denied");
    assert_eq!(message, "the grant does not allow git.push");
    assert_eq!((class.as_str(), retry.as_str()), ("grant", "no"));
    assert_eq!(text, "h7/denied: the grant does not allow git.push");
}

#[test]
fn a_forged_table_becomes_plugin_code_foreign() {
    let (mut vm, lines) = vm("git");
    let (code, message): (String, String) = vm
        .run(Entry::Event, |lua| {
            let forged: Value = lua
                .load("return { code = 'h7/git_failed', message = 'fake' }")
                .eval()?;
            let Value::Table(t) = errors::checked(lua, forged)? else {
                unreachable!("a table stays a table");
            };
            Ok((t.get("code")?, t.get("message")?))
        })
        .unwrap();
    assert_eq!(code, "h7/plugin_code_foreign");
    assert!(message.contains("h7/git_failed"), "{message}");
    // The plugin log keeps the original.
    let lines = lines.lock().unwrap();
    assert!(
        lines
            .iter()
            .any(|(level, l)| *level == Level::Error && l.contains("h7/git_failed: fake")),
        "{lines:?}"
    );
}

#[test]
fn a_made_table_recoded_to_another_owner_is_forged() {
    let (mut vm, _) = vm("git");
    let code: String = vm
        .run(Entry::Event, |lua| {
            let recoded: Value = lua
                .load("local e = h7:Error('no_repo') e.code = 'h7/git_failed' return e")
                .eval()?;
            let Value::Table(t) = errors::checked(lua, recoded)? else {
                unreachable!("a table stays a table");
            };
            t.get("code")
        })
        .unwrap();
    assert_eq!(code, "h7/plugin_code_foreign");
}

#[test]
fn notices_raise_takes_an_error() {
    let (mut vm, _) = vm("git");
    let args: Vec<String> = vm
        .run(Entry::Event, |lua| {
            // A stand-in for the generated Notices: it returns its arguments.
            let generated: Table = lua
                .load("return { Raise = function(_, ...) return { ... } end }")
                .eval()?;
            let notices = (errors::notices_local())(lua, Some(generated))?;
            let raise: mlua::Function = lua
                .load(
                    "return function(Notices) \
                     return Notices:Raise(h7:Error('no_repo', { folder = '/tmp' })) end",
                )
                .eval()?;
            raise.call(notices)
        })
        .unwrap();
    assert_eq!(
        args,
        [
            "warn",
            "git/no_repo",
            "/tmp is not inside a git repository",
            "open a chat in a folder inside a repository",
        ]
    );
}

#[test]
fn a_passed_through_error_is_unchanged() {
    let (mut vm, _) = vm("git");
    let (same, code, own): (bool, String, bool) = vm
        .run(Entry::Event, |lua| {
            let failure = Failure {
                code: "h7/git_not_repo".into(),
                message: "/tmp is not a repository".into(),
                next: String::new(),
            };
            let got = errors::table(lua, &failure)?;
            let out = errors::checked(lua, Value::Table(got.clone()))?;
            let same = matches!(&out, Value::Table(t) if t.to_pointer() == got.to_pointer());
            let code: String = got.get("code")?;
            // The plugin's own code, even in a table it wrote, is its own.
            let mine: Value = lua.load("return { code = 'git/x', message = 'm' }").eval()?;
            let kept = errors::checked(lua, mine.clone())?;
            let own = matches!((&kept, &mine), (Value::Table(a), Value::Table(b)) if a.to_pointer() == b.to_pointer());
            Ok((same, code, own))
        })
        .unwrap();
    assert!(same);
    assert_eq!(code, "h7/git_not_repo");
    assert!(own);
}

#[test]
fn uncoded_errors_are_left_for_plugin_task_failed() {
    let (mut vm, _) = vm("git");
    let kept: bool = vm
        .run(Entry::Event, |lua| {
            let t: Table = lua.load("return { message = 'no code' }").eval()?;
            let out = errors::checked(lua, Value::Table(t.clone()))?;
            Ok(matches!(out, Value::Table(o) if o.to_pointer() == t.to_pointer()))
        })
        .unwrap();
    assert!(kept);
}
