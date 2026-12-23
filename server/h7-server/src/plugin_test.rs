//! Run one plugin's specs without starting the server or resolving its home.
//! A loose script uses the tests folder beside it. Each spec gets its own
//! home and runtime, with none of the server's process or session hooks.
//!
//! A schema 3 plugin (`src/init.luau`) runs in the v2 harness instead
//! ([`h7_lua::harness`]): a fake H7 with service mocks, which also takes
//! `--update` (rewrite snapshots) and `-k <pattern>` (pick cases).

use std::env;
use std::ffi::OsString;
use std::fmt::Write;
use std::fs;
use std::io;
use std::path::{Path, PathBuf, absolute};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use h7_lua::{About, Scripts, Setup, TestResult};
use serde::Serialize;

const USAGE: &str = "usage: h7-server plugin-test <dir> [--json] [--update] [-k <pattern>]";
const LOAD_ERROR: u8 = 101;

pub fn command(args: impl Iterator<Item = OsString>) -> ExitCode {
    match run(args) {
        Ok((output, code)) => {
            println!("{output}");
            ExitCode::from(code)
        }
        Err(reason) => {
            eprintln!("h7-server: {reason}");
            ExitCode::from(LOAD_ERROR)
        }
    }
}

/// The arguments after the folder.
#[derive(Debug, Default, PartialEq)]
struct Flags {
    json: bool,
    update: bool,
    filter: Option<String>,
}

fn flags(mut args: impl Iterator<Item = OsString>) -> Result<Flags, String> {
    let mut flags = Flags::default();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--json") if !flags.json => flags.json = true,
            Some("--update") if !flags.update => flags.update = true,
            Some("-k") if flags.filter.is_none() => {
                let pattern = args.next().ok_or(USAGE)?;
                let pattern = pattern.into_string().map_err(|_| USAGE)?;
                flags.filter = Some(pattern);
            }
            _ => return Err(USAGE.into()),
        }
    }
    Ok(flags)
}

fn run(mut args: impl Iterator<Item = OsString>) -> Result<(String, u8), String> {
    let path = args.next().map(PathBuf::from).ok_or(USAGE)?;
    let bytes = path.as_os_str().as_encoded_bytes();
    if bytes.is_empty() || bytes.starts_with(b"-") {
        return Err(USAGE.into());
    }
    let Flags {
        json,
        update,
        filter,
    } = flags(args)?;
    if path.is_dir() && h7_lua::harness::is_v2(&path) {
        let options = h7_lua::harness::Options {
            update,
            filter,
            ..Default::default()
        };
        let tests = h7_lua::harness::run(&path, &options)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if tests.is_empty() {
            return Err("no test case matches the pattern".into());
        }
        return report(&tests, json);
    }
    if update || filter.is_some() {
        return Err("--update and -k need a schema 3 plugin (src/init.luau)".into());
    }
    // Keep the requested name and its tests even when the plugin is a link.
    // Paths must be absolute before we enter each spec's temporary home.
    let plugin = absolute(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let meta = fs::metadata(&plugin).map_err(|e| format!("{}: {e}", path.display()))?;
    let root = if meta.is_dir() {
        if !plugin.join("init.luau").is_file() {
            return Err(format!("{}: missing init.luau", path.display()));
        }
        plugin.as_path()
    } else if meta.is_file() && plugin.extension().is_some_and(|ext| ext == "luau") {
        plugin.parent().ok_or(USAGE)?
    } else {
        return Err(USAGE.into());
    };
    let dir = root.join("tests");
    let specs = spec_files(&dir)?;
    if specs.is_empty() {
        return Err(format!("no *.spec.luau files in {}", dir.display()));
    }
    let temp = absolute(env::temp_dir()).map_err(|e| format!("cannot locate temp folder: {e}"))?;
    let mut tests = Vec::new();
    for spec in specs {
        let home = Home::new(&temp).map_err(|e| format!("cannot create test home: {e}"))?;
        let scripts = home
            .stage(&plugin)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let code = fs::read_to_string(&spec).map_err(|e| format!("{}: {e}", spec.display()))?;
        env::set_current_dir(&home.0)
            .map_err(|e| format!("cannot work in {}: {e}", home.0.display()))?;
        let mut runtime = Scripts::load_with(Setup {
            dirs: vec![scripts],
            testkit: true,
            about: Some(About {
                version: env!("CARGO_PKG_VERSION").into(),
                git_ref: crate::pkg::REGISTRY_REF.into(),
                home: home.0.clone(),
            }),
            ..Setup::default()
        });
        let name = spec.file_name().ok_or(USAGE)?.to_string_lossy();
        let results = runtime
            .run_spec(&name, &code)
            .map_err(|e| format!("{}: {e}", spec.display()))?;
        drop(runtime);
        drop(home);
        tests.extend(results);
    }
    report(&tests, json)
}

fn spec_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut specs = Vec::new();
    let read_error = |e| format!("{}: {e}", dir.display());
    for entry in fs::read_dir(dir).map_err(read_error)? {
        let path = entry.map_err(read_error)?.path();
        if !path.as_os_str().as_encoded_bytes().ends_with(b".spec.luau") {
            continue;
        }
        let meta = fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if meta.is_file() {
            specs.push(path);
        }
    }
    specs.sort();
    Ok(specs)
}

/// An exclusively created directory. Even a failed load removes its home.
struct Home(PathBuf);

impl Home {
    fn new(temp: &Path) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = temp.join(format!(
            "h7-plugin-test-{}-{stamp}-{id}",
            std::process::id()
        ));
        fs::create_dir(&path)?;
        super::private_home(&path);
        Ok(Self(path))
    }

    /// The normal home loader sees just this entry and its sibling
    /// modules. Copy contents only, so a read-only source can be removed
    /// from the temporary home on Windows.
    fn stage(&self, plugin: &Path) -> io::Result<PathBuf> {
        let scripts = self.0.join("scripts");
        fs::create_dir(&scripts)?;
        let name = plugin
            .file_name()
            .ok_or_else(|| io::Error::other("missing plugin name"))?;
        let target = scripts.join(name);
        if plugin.is_dir() {
            fs::create_dir(&target)?;
            for entry in fs::read_dir(plugin)? {
                let entry = entry?;
                let path = entry.path();
                if (path.extension().is_some_and(|ext| ext == "luau")
                    || entry.file_name() == "plugin.toml")
                    && path.is_file()
                {
                    fs::write(target.join(entry.file_name()), fs::read(path)?)?;
                }
            }
        } else {
            fs::write(target, fs::read(plugin)?)?;
        }
        Ok(scripts)
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        // Windows holds the working directory open until we leave it.
        if let Some(parent) = self.0.parent()
            && let Err(e) = env::set_current_dir(parent)
        {
            eprintln!("h7-server: cannot leave {}: {e}", self.0.display());
        }
        if let Err(e) = fs::remove_dir_all(&self.0) {
            eprintln!(
                "h7-server: cannot remove test home {}: {e}",
                self.0.display()
            );
        }
    }
}

#[derive(Serialize)]
struct Report<'a> {
    passed: usize,
    failed: usize,
    tests: &'a [TestResult],
}

/// Reserve 101 for bad arguments and load errors.
fn report(tests: &[TestResult], json: bool) -> Result<(String, u8), String> {
    let failed = tests.iter().filter(|test| !test.ok).count();
    let passed = tests.len() - failed;
    let code = failed.min(100) as u8;
    if json {
        let text = serde_json::to_string(&Report {
            passed,
            failed,
            tests,
        })
        .map_err(|e| e.to_string())?;
        return Ok((text, code));
    }
    let mut text = String::new();
    for (i, test) in tests.iter().enumerate() {
        let status = if test.ok { "ok" } else { "not ok" };
        let name = test.name.replace(['\r', '\n'], " ");
        let _ = write!(text, "{status} {} - {name}", i + 1);
        if let Some(message) = &test.message {
            let _ = write!(text, " # {}", message.replace(['\r', '\n'], " "));
        }
        text.push('\n');
    }
    let _ = write!(text, "{passed} passed, {failed} failed");
    Ok((text, code))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::*;
    use serde_json::json;

    #[test]
    fn tap_json_and_exit_codes() {
        let fail = || TestResult {
            name: "suite > second".into(),
            ok: false,
            message: Some("expected 2,\ngot 3".into()),
        };
        let tests = [
            TestResult {
                name: "suite > first".into(),
                ok: true,
                message: None,
            },
            fail(),
        ];
        let (tap, code) = report(&tests, false).unwrap();
        assert_eq!(
            tap,
            "ok 1 - suite > first\nnot ok 2 - suite > second # expected 2, got 3\n1 passed, 1 failed"
        );
        assert_eq!(code, 1);
        let (json, code) = report(&tests, true).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&json).unwrap(),
            json!({
                "passed": 1, "failed": 1, "tests": [
                    {"name": "suite > first", "ok": true},
                    {"name": "suite > second", "ok": false, "message": "expected 2,\ngot 3"},
                ]
            })
        );
        assert_eq!(code, 1);
        assert_eq!(report(&tests[..1], false).unwrap().1, 0);
        let many: Vec<_> = (0..123).map(|_| fail()).collect();
        assert_eq!(report(&many, false).unwrap().1, 100);
        assert_eq!(command(std::iter::empty()), ExitCode::from(101));
    }

    #[test]
    fn flags_after_the_folder() {
        let parse = |args: &[&str]| flags(args.iter().map(OsString::from));
        assert_eq!(parse(&[]).unwrap(), Flags::default());
        assert_eq!(
            parse(&["--update", "-k", "top bar", "--json"]).unwrap(),
            Flags {
                json: true,
                update: true,
                filter: Some("top bar".into()),
            }
        );
        assert!(parse(&["-k"]).is_err());
        assert!(parse(&["--json", "--json"]).is_err());
        assert!(parse(&["--watch"]).is_err());
    }
}
