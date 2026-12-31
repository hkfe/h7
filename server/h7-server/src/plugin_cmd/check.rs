//! `h7-server plugin check`: every problem of each plugin folder, and
//! whether this H7 can start it.

use std::path::{Path, PathBuf};

use h7_errors::{Coded, codes};
use h7_plugins_host::catalog;
use h7_plugins_host::host::PLUGIN_API;
use h7_plugins_host::manifest::{self, Level, Manifest, Problem};
use semver::Version;

use crate::term::Term;

/// One folder's problems.
#[derive(Debug)]
pub struct Checked {
    pub dir: PathBuf,
    pub problems: Vec<Problem>,
}

impl Checked {
    /// An error-level problem stops the plugin.
    pub fn failed(&self) -> bool {
        self.problems.iter().any(|p| p.level == Level::Error)
    }

    /// One line per problem, or `ok <dir>`; on a terminal (`t`), the
    /// folder with a check or a cross and its problems under it.
    pub fn render(&self, t: &Term) -> String {
        let shown = self.dir.display().to_string();
        if self.problems.is_empty() {
            return t.ok(&format!("ok {shown}"), &shown, "no problems");
        }
        let lines: Vec<String> = self
            .problems
            .iter()
            .map(|p| t.detail(&format!("{shown}: {p}"), &p.to_string()))
            .collect();
        if !t.rich {
            return lines.join("\n");
        }
        let count = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
        let errors = self
            .problems
            .iter()
            .filter(|p| p.level == Level::Error)
            .count();
        let head = if errors > 0 {
            t.fail("", &shown, &count(errors, "problem"))
        } else {
            t.warn("", &shown, &count(self.problems.len(), "warning"))
        };
        format!("{head}\n{}", lines.join("\n"))
    }
}

/// Checks each folder. `strict`: a plugin this H7 (`h7`) cannot start is
/// an error; otherwise a warning, since the registry also serves older
/// H7s.
pub fn check_dirs(dirs: &[PathBuf], strict: bool, h7: &Version) -> Vec<Checked> {
    dirs.iter()
        .map(|dir| {
            // `.` is named by the folder it is, as the manifest names it.
            let dir = super::pack::resolved(dir).unwrap_or_else(|_| dir.clone());
            Checked {
                problems: check_one(&dir, strict, h7),
                dir,
            }
        })
        .collect()
}

fn check_one(dir: &Path, strict: bool, h7: &Version) -> Vec<Problem> {
    let mut out = manifest::check_dir(dir);
    // A parked capability is judged for the H7 asked about (contract spec
    // 7.6): a warning before PARKED_REFUSES_FROM, an error from it on.
    let parked = manifest::parked_level(h7);
    for p in &mut out {
        if p.code.as_str() == codes::CHECK_PARKED.as_str() {
            p.level = parked;
        }
    }
    if let Ok(m) = manifest::parse_dir(dir) {
        let level = if strict { Level::Error } else { Level::Warn };
        out.extend(fit(&m, h7).into_iter().map(|p| p.with_level(level)));
    }
    out
}

/// Why this H7 (`h7`) would not start plugin `m`, as the host decides at
/// start: its schema, plugin API, H7 version and `[services]`. Empty when
/// it starts.
pub fn fit(m: &Manifest, h7: &Version) -> Vec<Problem> {
    let mut out = Vec::new();
    if m.schema < 3 {
        out.push(
            Problem::core(
                &m.name,
                codes::legacy::NEEDS_MIGRATE,
                format!(
                    "{} is written for plugin.toml schema {}; this H7 runs schema 4",
                    m.name, m.schema
                ),
            )
            .with_key(vec!["schema".into()]),
        );
        return out;
    }
    if let Some(old) = manifest::api_old(m) {
        out.push(old);
    } else if !m.h7.api.matches(&PLUGIN_API) {
        out.push(
            Problem::core(
                &m.name,
                codes::legacy::API_MISMATCH,
                format!(
                    "{} needs plugin API {}; this H7 has {PLUGIN_API}",
                    m.name, m.h7.api
                ),
            )
            .with_key(vec!["schema".into()]),
        );
    }
    // As the host decides: 0.6.0-dev meets a floor of 0.6.0.
    if let Some(min) = &m.h7.min
        && manifest::cmp_release(h7, min).is_lt()
    {
        out.push(
            Problem::core(
                &m.name,
                codes::legacy::H7_TOO_OLD,
                format!("{} needs H7 {min} or newer; this is {h7}", m.name),
            )
            .with_key(vec!["h7".into(), "min".into()]),
        );
    }
    if let Err(e) = catalog::uses(m, h7_services_api::registry::GRANTS) {
        let mut p = Problem::core(&m.name, e.code(), format!("this H7 cannot start it: {e}"))
            .with_key(vec!["services".into()]);
        if let Some(next) = e.next_step() {
            p.message = format!("{} ({next})", p.message);
        }
        out.push(p);
    }
    out
}

/// The folders' problems as JSON: `[{dir, ok, problems: [{code, level,
/// message, key, at}]}]`.
pub fn to_json(checked: &[Checked]) -> serde_json::Value {
    let folders: Vec<serde_json::Value> = checked
        .iter()
        .map(|c| {
            let problems: Vec<serde_json::Value> = c
                .problems
                .iter()
                .map(|p| {
                    serde_json::json!({
                        "plugin": p.plugin,
                        "code": p.code.as_str(),
                        "level": p.level.as_str(),
                        "message": p.message,
                        "key": p.key,
                        "at": p.at.as_ref().map(|(file, line, column)| {
                            serde_json::json!({ "file": file, "line": line, "column": column })
                        }),
                    })
                })
                .collect();
            serde_json::json!({
                "dir": c.dir,
                "ok": !c.failed(),
                "problems": problems,
            })
        })
        .collect();
    serde_json::Value::Array(folders)
}

#[cfg(test)]
mod fit_tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]
    use super::*;

    fn with_min(min: &str) -> Manifest {
        let text = format!(
            "schema = 4\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"t\"\n\n[h7]\nmin = \"{min}\"\n"
        );
        manifest::parse(&text, "plugin.toml").expect("a valid plugin.toml")
    }

    fn codes(m: &Manifest, h7: &str) -> Vec<String> {
        let h7 = Version::parse(h7).unwrap();
        fit(m, &h7)
            .iter()
            .map(|p| p.code.as_str().to_string())
            .collect()
    }

    #[test]
    fn a_dev_build_meets_its_own_release_as_a_floor() {
        assert!(codes(&with_min("0.6.0"), "0.6.0-dev").is_empty());
        assert!(codes(&with_min("0.6.0"), "0.6.0").is_empty());
        assert!(codes(&with_min("0.5.0"), "0.6.0-dev").is_empty());
    }

    #[test]
    fn a_floor_above_the_release_still_refuses() {
        assert_eq!(codes(&with_min("0.6.1"), "0.6.0-dev"), ["h7/h7_too_old"]);
        assert_eq!(codes(&with_min("0.7.0"), "0.6.0"), ["h7/h7_too_old"]);
    }

    #[test]
    fn a_plugin_api_2_manifest_is_refused_with_the_migrate_step() {
        let text = "schema = 3\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"t\"\n";
        let m = manifest::parse(text, "plugin.toml").expect("schema 3 still reads");
        let h7 = Version::parse("0.6.0-dev").unwrap();
        let problems = fit(&m, &h7);
        let got: Vec<&str> = problems.iter().map(|p| p.code.as_str()).collect();
        assert_eq!(got, ["h7/plugin_api_old"]);
        assert!(
            problems[0].message.contains("plugin migrate"),
            "{problems:?}"
        );
    }
}

#[cfg(test)]
mod parked_tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]
    use super::*;

    /// A plugin folder that declares a tool, which is parked.
    fn with_a_tool(root: &Path) -> PathBuf {
        let dir = root.join("demo");
        for sub in ["src", "tests", "assets"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        let manifest = "schema = 4\nname = \"demo\"\nversion = \"0.1.0\"\ndescription = \"d\"\n\
                        [services]\ntools = \"^1.0\"\n\
                        [tools.status]\ndescription = \"The status\"\n";
        std::fs::write(dir.join("plugin.toml"), manifest).unwrap();
        std::fs::write(dir.join("README.md"), "# demo\n").unwrap();
        std::fs::write(dir.join("CHANGELOG.md"), "## 0.1.0\n").unwrap();
        std::fs::write(dir.join("src").join("init.luau"), "--!strict\n").unwrap();
        std::fs::write(dir.join("tests").join("a.spec.luau"), "--!strict\n").unwrap();
        dir
    }

    fn parked(dir: &Path, h7: &str) -> Vec<Level> {
        check_one(dir, false, &Version::parse(h7).unwrap())
            .into_iter()
            .filter(|p| p.code.as_str() == codes::CHECK_PARKED.as_str())
            .map(|p| p.level)
            .collect()
    }

    #[test]
    fn a_tools_table_warns_until_the_version_that_refuses_it() {
        let root = tempfile::tempdir().unwrap();
        let dir = with_a_tool(root.path());
        assert_eq!(parked(&dir, "0.6.0-dev"), [Level::Warn]);
        assert_eq!(parked(&dir, "0.6.9"), [Level::Warn]);
        assert_eq!(parked(&dir, "0.7.0-dev"), [Level::Error]);
        assert_eq!(parked(&dir, "0.7.1"), [Level::Error]);
    }

    #[test]
    fn the_switch_is_one_version() {
        assert_eq!(manifest::PARKED_REFUSES_FROM, Version::new(0, 7, 0));
    }
}

#[cfg(test)]
mod render_tests {
    use super::*;

    #[test]
    fn a_folder_with_no_problems_says_ok() {
        let c = Checked {
            dir: PathBuf::from("plugins/a"),
            problems: Vec::new(),
        };
        assert_eq!(c.render(&Term::PLAIN), format!("ok {}", c.dir.display()));
        let rich = Term {
            rich: true,
            truecolor: false,
            unicode: true,
        };
        let shown = c.render(&rich);
        assert!(
            shown.contains('\u{2713}') && shown.contains("no problems"),
            "{shown}"
        );
    }
}
