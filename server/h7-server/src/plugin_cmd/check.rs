//! `h7-server plugin check`: every problem of each plugin folder, and
//! whether this H7 can start it.

use std::collections::BTreeMap;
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

/// Checks each folder. `strict`: a plugin this H7 (`h7`) cannot start, or
/// a command name it shares, is an error; otherwise a warning, since the
/// registry also serves older H7s.
pub fn check_dirs(dirs: &[PathBuf], strict: bool, h7: &Version) -> Vec<Checked> {
    let mut checked: Vec<Checked> = dirs
        .iter()
        .map(|dir| {
            // `.` is named by the folder it is, as the manifest names it.
            let dir = super::pack::resolved(dir).unwrap_or_else(|_| dir.clone());
            Checked {
                problems: check_one(&dir, strict, h7),
                dir,
            }
        })
        .collect();
    let manifests: Vec<Option<Manifest>> = checked
        .iter()
        .map(|c| manifest::parse_dir(&c.dir).ok())
        .collect();
    let level = if strict { Level::Error } else { Level::Warn };
    for (c, found) in checked.iter_mut().zip(collisions(&manifests, level)) {
        c.problems.extend(found);
    }
    checked
}

/// The command names each plugin shares (contract spec 8.8): a client
/// command (`/clear`), a built-in one (`/model`), or another plugin's among
/// those checked together, as CI checks every registry plugin. Between two
/// plugins the first by name keeps the name, as the catalog merges them, so
/// the other is flagged. One list per manifest, in order.
pub fn collisions(manifests: &[Option<Manifest>], level: Level) -> Vec<Vec<Problem>> {
    let mut out: Vec<Vec<Problem>> = vec![Vec::new(); manifests.len()];
    let client = |n: &str| {
        h7_services_api::registry::CLIENT_COMMANDS
            .iter()
            .any(|c| c.name.eq_ignore_ascii_case(n))
    };
    let builtin = |n: &str| {
        h7_commands::COMMANDS
            .iter()
            .any(|c| c.name.eq_ignore_ascii_case(n))
    };
    // Each command name, lowercased: the plugins that declare it, by name.
    let mut owners: BTreeMap<String, Vec<(&str, usize)>> = BTreeMap::new();
    for (i, m) in manifests.iter().enumerate() {
        let Some(m) = m else { continue };
        for name in m.commands.keys() {
            let flag = |why: String| {
                Problem::core(&m.name, codes::NAME_COLLISION, why)
                    .with_key(vec!["commands".into(), name.clone()])
                    .with_level(level)
            };
            if client(name) {
                out[i].push(flag(format!(
                    "/{name} is a client command: a window runs it itself, so this one is only reached as /{}:{name}; rename it",
                    m.name
                )));
            } else if builtin(name) {
                out[i].push(flag(format!(
                    "/{name} is an H7 command, so this one is only reached as /{}:{name}; rename it",
                    m.name
                )));
            } else {
                owners
                    .entry(name.to_ascii_lowercase())
                    .or_default()
                    .push((m.name.as_str(), i));
            }
        }
    }
    for (name, mut plugins) in owners {
        plugins.sort();
        plugins.dedup_by(|a, b| a.0 == b.0);
        let Some(((winner, _), rest)) = plugins.split_first() else {
            continue;
        };
        for (plugin, i) in rest {
            out[*i].push(
                Problem::core(
                    plugin,
                    codes::NAME_COLLISION,
                    format!(
                        "/{name} is also {winner}'s command, which keeps it, so this one is only reached as /{plugin}:{name}; rename it"
                    ),
                )
                .with_key(vec!["commands".into(), name.clone()])
                .with_level(level),
            );
        }
    }
    out
}

fn check_one(dir: &Path, strict: bool, h7: &Version) -> Vec<Problem> {
    let mut out = manifest::check_dir(dir);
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
                    "{} is written for plugin.toml schema {}; this H7 runs schema 3",
                    m.name, m.schema
                ),
            )
            .with_key(vec!["schema".into()]),
        );
        return out;
    }
    if !m.h7.api.matches(&PLUGIN_API) {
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
            "schema = 3\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"t\"\n\n[h7]\nmin = \"{min}\"\n"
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
}

#[cfg(test)]
mod collision_tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]
    use super::*;

    fn with_commands(name: &str, commands: &[&str]) -> Option<Manifest> {
        let mut text =
            format!("schema = 3\nname = \"{name}\"\nversion = \"1.0.0\"\ndescription = \"t\"\n");
        for c in commands {
            text.push_str(&format!("\n[commands.{c}]\ndescription = \"does {c}\"\n"));
        }
        Some(manifest::parse(&text, "plugin.toml").expect("a valid plugin.toml"))
    }

    fn flagged(found: &[Problem]) -> Vec<(&str, &str, Level)> {
        found
            .iter()
            .map(|p| (p.code.as_str(), p.key[1].as_str(), p.level))
            .collect()
    }

    #[test]
    fn a_plugin_command_named_clear_or_model_is_flagged() {
        let found = collisions(
            &[with_commands("p", &["clear", "model", "own"])],
            Level::Error,
        );
        assert_eq!(
            flagged(&found[0]),
            [
                ("h7/name_collision", "clear", Level::Error),
                ("h7/name_collision", "model", Level::Error),
            ]
        );
        assert!(
            found[0][0].message.contains("/p:clear"),
            "{}",
            found[0][0].message
        );
    }

    #[test]
    fn of_two_plugins_with_one_command_the_later_by_name_is_flagged() {
        let found = collisions(
            &[
                with_commands("zed", &["deploy"]),
                None,
                with_commands("alpha", &["deploy", "ship"]),
            ],
            Level::Warn,
        );
        assert_eq!(
            flagged(&found[0]),
            [("h7/name_collision", "deploy", Level::Warn)]
        );
        assert!(
            found[0][0].message.contains("alpha's command"),
            "{}",
            found[0][0].message
        );
        assert!(found[1].is_empty());
        assert!(found[2].is_empty(), "alpha keeps it");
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
