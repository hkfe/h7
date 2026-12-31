//! `h7-server plugin check`: every problem of each plugin folder, and
//! whether this H7 can start it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use h7_errors::{Coded, codes};
use h7_plugins_host::catalog;
use h7_plugins_host::host::PLUGIN_API;
use h7_plugins_host::manifest::{self, Manifest, Problem, Severity};
use semver::Version;

use crate::term::Term;

// `REGISTRY_COMMANDS`, from build.rs.
include!(concat!(env!("OUT_DIR"), "/registry_commands.rs"));

/// One folder's problems.
#[derive(Debug)]
pub struct Checked {
    pub dir: PathBuf,
    pub problems: Vec<Problem>,
}

impl Checked {
    /// An error-level problem stops the plugin.
    pub fn failed(&self) -> bool {
        self.problems.iter().any(|p| p.level == Severity::Error)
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
            .filter(|p| p.level == Severity::Error)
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
    let level = if strict {
        Severity::Error
    } else {
        Severity::Warn
    };
    let found = collisions(&manifests, REGISTRY_COMMANDS, level);
    for (c, found) in checked.iter_mut().zip(found) {
        c.problems.extend(found);
    }
    checked
}

/// The command names each plugin shares (contract spec 8.8): a client
/// command (`/clear`), a built-in one (`/model`), another plugin's among
/// those checked together, or a registry plugin's (`registry`, as
/// (plugin, command)). A registry plugin that is also checked counts as
/// checked, so CI's run over every registry plugin flags each clash once.
/// Between two plugins the first by name keeps the name, as the catalog
/// merges them, so the other is flagged; a checked plugin that keeps a
/// name a registry plugin also has is flagged too, as the two clash when
/// both are installed. One list per manifest, in order.
pub fn collisions(
    manifests: &[Option<Manifest>],
    registry: &[(&str, &str)],
    level: Severity,
) -> Vec<Vec<Problem>> {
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
    // Each command name, lowercased: the plugins that declare it, by
    // name, with their place in `manifests` (none for a registry plugin).
    let mut owners: BTreeMap<String, Vec<(&str, Option<usize>)>> = BTreeMap::new();
    for (i, m) in manifests.iter().enumerate() {
        let Some(m) = m else { continue };
        for name in m.commands.keys() {
            let flag = |why: String| {
                Problem::core(&m.name, codes::CATALOG_NAME_COLLISION, why)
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
                    .push((m.name.as_str(), Some(i)));
            }
        }
    }
    let checked = |plugin: &str| manifests.iter().flatten().any(|m| m.name == plugin);
    for &(plugin, name) in registry {
        if checked(plugin) {
            continue;
        }
        if let Some(plugins) = owners.get_mut(&name.to_ascii_lowercase()) {
            plugins.push((plugin, None));
        }
    }
    for (name, mut plugins) in owners {
        plugins.sort();
        plugins.dedup_by(|a, b| a.0 == b.0);
        let Some(((winner, first), rest)) = plugins.split_first() else {
            continue;
        };
        let flag = |plugin: &str, why: String| {
            Problem::core(plugin, codes::CATALOG_NAME_COLLISION, why)
                .with_key(vec!["commands".into(), name.clone()])
                .with_level(level)
        };
        for (plugin, i) in rest {
            let Some(i) = *i else { continue };
            out[i].push(flag(
                plugin,
                format!(
                    "/{name} is also {winner}'s command, which keeps it, so this one is only reached as /{plugin}:{name}; rename it"
                ),
            ));
        }
        // A checked plugin keeps the name, but a registry plugin has it too.
        if let Some(i) = *first {
            let theirs: Vec<&str> = rest
                .iter()
                .filter(|(_, at)| at.is_none())
                .map(|(p, _)| *p)
                .collect();
            if !theirs.is_empty() {
                let reached: Vec<String> = theirs.iter().map(|p| format!("/{p}:{name}")).collect();
                out[i].push(flag(
                    winner,
                    format!(
                        "/{name} is also a command of {} in the registry: where both are installed, this one keeps it and theirs is only reached as {}; rename it",
                        theirs.join(", "),
                        reached.join(", ")
                    ),
                ));
            }
        }
    }
    out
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
        let level = if strict {
            Severity::Error
        } else {
            Severity::Warn
        };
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
                codes::MANIFEST_NEEDS_MIGRATE,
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
                codes::PLUGIN_API_MISMATCH,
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
                codes::PLUGIN_NEEDS_NEWER_H7,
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
        assert_eq!(
            codes(&with_min("0.6.1"), "0.6.0-dev"),
            ["h7/plugin_needs_newer_h7"]
        );
        assert_eq!(
            codes(&with_min("0.7.0"), "0.6.0"),
            ["h7/plugin_needs_newer_h7"]
        );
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

    fn parked(dir: &Path, h7: &str) -> Vec<Severity> {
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
        assert_eq!(parked(&dir, "0.6.0-dev"), [Severity::Warn]);
        assert_eq!(parked(&dir, "0.6.9"), [Severity::Warn]);
        assert_eq!(parked(&dir, "0.7.0-dev"), [Severity::Error]);
        assert_eq!(parked(&dir, "0.7.1"), [Severity::Error]);
    }

    #[test]
    fn the_switch_is_one_version() {
        assert_eq!(manifest::PARKED_REFUSES_FROM, Version::new(0, 7, 0));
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

    fn flagged(found: &[Problem]) -> Vec<(&str, &str, Severity)> {
        found
            .iter()
            .map(|p| (p.code.as_str(), p.key[1].as_str(), p.level))
            .collect()
    }

    #[test]
    fn a_plugin_command_named_clear_or_model_is_flagged() {
        let found = collisions(
            &[with_commands("p", &["clear", "model", "own"])],
            &[],
            Severity::Error,
        );
        assert_eq!(
            flagged(&found[0]),
            [
                ("h7/catalog_name_collision", "clear", Severity::Error),
                ("h7/catalog_name_collision", "model", Severity::Error),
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
            &[],
            Severity::Warn,
        );
        assert_eq!(
            flagged(&found[0]),
            [("h7/catalog_name_collision", "deploy", Severity::Warn)]
        );
        assert!(
            found[0][0].message.contains("alpha's command"),
            "{}",
            found[0][0].message
        );
        assert!(found[1].is_empty());
        assert!(found[2].is_empty(), "alpha keeps it");
    }

    #[test]
    fn a_command_a_registry_plugin_also_has_is_flagged() {
        let registry = [("fork", "fork"), ("worktrees", "wt")];
        let found = collisions(
            &[
                with_commands("zed", &["fork"]),
                with_commands("alpha", &["wt", "own"]),
            ],
            &registry,
            Severity::Error,
        );
        assert_eq!(
            flagged(&found[0]),
            [("h7/catalog_name_collision", "fork", Severity::Error)]
        );
        assert!(
            found[0][0].message.contains("fork's command"),
            "{}",
            found[0][0].message
        );
        // alpha keeps /wt over worktrees, but the two still clash.
        assert_eq!(
            flagged(&found[1]),
            [("h7/catalog_name_collision", "wt", Severity::Error)]
        );
        assert!(
            found[1][0].message.contains("/worktrees:wt"),
            "{}",
            found[1][0].message
        );
    }

    #[test]
    fn a_registry_plugin_that_is_checked_counts_as_checked() {
        let found = collisions(
            &[with_commands("fork", &["fork"])],
            &[("fork", "fork")],
            Severity::Error,
        );
        assert!(found[0].is_empty(), "{:?}", found[0]);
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
