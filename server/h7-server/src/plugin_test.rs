//! Run one plugin's specs without starting the server or resolving its home.
//! A loose script uses the tests folder beside it. Each spec gets its own
//! home and runtime, with none of the server's process or session hooks.

use std::fmt::Write;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use h7_lua::{About, Scripts, Setup, TestResult};
use serde::Serialize;

const USAGE: &str = "usage: h7-server plugin-test <dir> [--json]";
const LOAD_ERROR: u8 = 101;

pub fn command(args: &[String]) -> ExitCode {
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

fn run(args: &[String]) -> Result<(String, u8), String> {
    let (path, json) = match args {
        [path] => (path, false),
        [path, flag] if flag == "--json" => (path, true),
        _ => return Err(USAGE.into()),
    };
    if path.starts_with('-') {
        return Err(USAGE.into());
    }
    let plugin = fs::canonicalize(path).map_err(|e| format!("{path}: {e}"))?;
    let root = if plugin.is_dir() {
        if !plugin.join("init.luau").is_file() {
            return Err(format!("{path}: missing init.luau"));
        }
        plugin.as_path()
    } else if plugin.is_file() && plugin.extension().is_some_and(|ext| ext == "luau") {
        plugin.parent().ok_or(USAGE)?
    } else {
        return Err(USAGE.into());
    };
    let dir = root.join("tests");
    let specs = spec_files(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if specs.is_empty() {
        return Err(format!("no *.spec.luau files in {}", dir.display()));
    }
    let mut tests = Vec::new();
    for spec in specs {
        let home = Home::new().map_err(|e| format!("cannot create test home: {e}"))?;
        let scripts = home.stage(&plugin).map_err(|e| format!("{path}: {e}"))?;
        let code = fs::read_to_string(&spec).map_err(|e| format!("{}: {e}", spec.display()))?;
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
        tests.extend(results);
    }
    report(&tests, json)
}

fn spec_files(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut specs = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().ends_with(".spec.luau") && entry.path().is_file() {
            specs.push(entry.path());
        }
    }
    specs.sort();
    Ok(specs)
}

/// An exclusively created directory. Even a failed load removes its home.
struct Home(PathBuf);

impl Home {
    fn new() -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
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
        let _ = fs::remove_dir_all(&self.0);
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
        assert_eq!(command(&[]), ExitCode::from(101));
    }

    #[test]
    fn only_the_requested_plugin_runs_and_each_spec_starts_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let plugin = dir.path().join("hello");
        let tests = plugin.join("tests");
        fs::create_dir_all(&tests).unwrap();
        fs::write(dir.path().join("hello.luau"), "error('shadow')").unwrap();
        fs::write(plugin.join("name.luau"), "return 'world'").unwrap();
        fs::write(
            plugin.join("init.luau"),
            r#"
local count = 0
local name = h7.require("hello/name")
h7.command("hello", "", function(_, ctx)
  count += 1
  ctx.notify(name .. count)
end)"#,
        )
        .unwrap();
        for name in ["b", "a"] {
            fs::write(
                tests.join(format!("{name}.spec.luau")),
                format!(
                    r#"
h7test.it("{name}", function()
  h7test.expect(h7test.command("hello")[1]):to_equal("world1")
end)"#
                ),
            )
            .unwrap();
        }
        let arg = plugin.display().to_string();
        let (text, code) = run(std::slice::from_ref(&arg)).unwrap();
        assert_eq!(text, "ok 1 - a\nok 2 - b\n2 passed, 0 failed");
        assert_eq!(code, 0);
        fs::write(plugin.join("init.luau"), "error('broken')").unwrap();
        assert_eq!(command(&[arg]), ExitCode::from(101));
    }

    #[test]
    fn a_loose_file_uses_the_tests_beside_it_and_a_temporary_home() {
        let dir = tempfile::tempdir().unwrap();
        let plugin = dir.path().join("solo.luau");
        fs::write(&plugin, "return h7.about().home").unwrap();
        fs::write(dir.path().join("other.luau"), "error('unrelated')").unwrap();
        let tests = dir.path().join("tests");
        fs::create_dir(&tests).unwrap();
        let spec = tests.join("home.spec.luau");
        fs::write(&spec, r#"h7test.it(h7.require("solo"), function() end)"#).unwrap();
        let args = [plugin.display().to_string(), "--json".into()];
        let (text, code) = run(&args).unwrap();
        assert_eq!(code, 0);
        let report: serde_json::Value = serde_json::from_str(&text).unwrap();
        let home = Path::new(report["tests"][0]["name"].as_str().unwrap());
        assert_eq!(home.parent().unwrap(), std::env::temp_dir());
        assert!(!home.exists());
        fs::write(spec, "not a valid spec").unwrap();
        assert_eq!(command(&args), ExitCode::from(101));
    }
}
