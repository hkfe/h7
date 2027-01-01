//! Which builds an install or update needs: the plugins asked for and
//! the dependencies they declare, newest first, dependencies before the
//! plugins that need them (spec: "deps auto-installed").
//!
//! The choice is greedy, without backtracking: each plugin gets the
//! newest version that every requirement known so far allows. An
//! installed plugin that satisfies its requirement is kept. A conflict
//! fails with the two requirements named.

use std::collections::BTreeMap;

use semver::{Version, VersionReq};

use super::index::{Build, Index};

/// An installed plugin, as the resolver sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct Installed {
    pub version: Version,
    pub dependencies: BTreeMap<String, VersionReq>,
}

/// A plugin asked for.
#[derive(Debug, Clone)]
pub struct Want {
    pub name: String,
    pub req: VersionReq,
    /// Take the newest allowed even when the installed one satisfies.
    pub upgrade: bool,
    /// May move it to an older version than the one installed: an install
    /// by version (plugin API v3 17.1). Its dependencies never move back.
    pub older: bool,
}

/// A build to install.
#[derive(Debug, Clone)]
pub struct Pick {
    pub name: String,
    pub version: Version,
    pub build: Build,
    /// Asked for (not only a dependency).
    pub explicit: bool,
}

struct Resolver<'a> {
    index: &'a Index,
    installed: &'a BTreeMap<String, Installed>,
    h7: &'a Version,
    /// Every requirement on a plugin so far, and who made it.
    needs: BTreeMap<String, Vec<(String, VersionReq)>>,
    picked: BTreeMap<String, Version>,
    /// Kept at the installed version.
    kept: Vec<String>,
    order: Vec<Pick>,
}

/// The builds to install for `wants`, in install order.
pub fn plan(
    index: &Index,
    installed: &BTreeMap<String, Installed>,
    wants: &[Want],
    h7: &Version,
    // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
) -> Result<Vec<Pick>, String> {
    let replaced = |name: &str| wants.iter().any(|w| w.name == name);
    let mut needs: BTreeMap<String, Vec<(String, VersionReq)>> = BTreeMap::new();
    // What the installed plugins that stay need still holds.
    for (who, plugin) in installed.iter().filter(|(n, _)| !replaced(n)) {
        for (dep, req) in &plugin.dependencies {
            (needs.entry(dep.clone()).or_default()).push((who.clone(), req.clone()));
        }
    }
    let mut r = Resolver {
        index,
        installed,
        h7,
        needs,
        picked: BTreeMap::new(),
        kept: Vec::new(),
        order: Vec::new(),
    };
    for want in wants {
        r.visit(&want.name, &want.req, "you", want.upgrade, true, want.older)?;
    }
    Ok(r.order)
}

impl Resolver<'_> {
    #[allow(clippy::too_many_arguments)]
    fn visit(
        &mut self,
        name: &str,
        req: &VersionReq,
        who: &str,
        upgrade: bool,
        explicit: bool,
        older: bool,
        // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
    ) -> Result<(), String> {
        let earlier = self.needs.get(name).cloned().unwrap_or_default();
        (self.needs.entry(name.into()).or_default()).push((who.into(), req.clone()));
        if let Some(version) = self.picked.get(name) {
            if req.matches(version) {
                return Ok(());
            }
            // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
            return Err(format!(
                "{who} needs {name} {req}, but {name} {version} was chosen"
            ));
        }
        if let Some(at) = self.kept.iter().position(|k| k == name) {
            match self.installed.get(name) {
                // A later, tighter requirement: pick again, within the
                // earlier ones too.
                Some(have) if !req.matches(&have.version) => {
                    self.kept.remove(at);
                }
                _ => return Ok(()),
            }
        }
        if let Some(have) = self.installed.get(name)
            && !upgrade
            && req.matches(&have.version)
        {
            self.kept.push(name.into());
            return Ok(());
        }
        let also: Vec<&VersionReq> = earlier.iter().map(|(_, r)| r).collect();
        let found = self.index.newest(name, req, &also, self.h7);
        // Never older than the installed version unless asked for by
        // version; a rollback moves back through the kept builds instead
        // (plugin API v3 17.1). The installed one stays if it fits, else a
        // conflict.
        if let Some(have) = self.installed.get(name)
            && found
                .as_ref()
                .ok()
                .is_none_or(|(v, _)| **v < have.version && !older)
        {
            if req.matches(&have.version) && also.iter().all(|r| r.matches(&have.version)) {
                self.kept.push(name.into());
                return Ok(());
            }
            if found.is_ok() {
                // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
                return Err(format!(
                    "{who} needs {name} {req}, but {name} {} is installed; \
                     H7 does not move a plugin to an older version",
                    have.version
                ));
            }
        }
        let (version, build) = match found {
            Ok(found) => found,
            Err(why) => return Err(self.explain(name, req, who, &earlier, why)),
        };
        let (version, build) = (version.clone(), build.clone());
        self.picked.insert(name.into(), version.clone());
        if self.installed.contains_key(name) {
            // The installed version is replaced: what it needed no longer holds.
            for reqs in self.needs.values_mut() {
                reqs.retain(|(by, _)| by != name);
            }
        }
        for (dep, dep_req) in &build.dependencies {
            self.visit(dep, dep_req, name, false, false, false)?;
        }
        // Asked for earlier and kept, then picked again for a dependency.
        let explicit = explicit || earlier.iter().any(|(by, _)| by == "you");
        self.order.push(Pick {
            name: name.into(),
            version,
            build,
            explicit,
        });
        Ok(())
    }

    /// Why no version fits: a conflict with an earlier requirement when
    /// that is the cause.
    fn explain(
        &self,
        name: &str,
        req: &VersionReq,
        who: &str,
        earlier: &[(String, VersionReq)],
        why: String,
    ) -> String {
        if self.index.newest(name, req, &[], self.h7).is_err() {
            return why;
        }
        // The first earlier requirement that clashes on its own; else the
        // clash takes several, and the first stands for them.
        let clashes =
            |(_, r): &&(String, VersionReq)| self.index.newest(name, req, &[r], self.h7).is_err();
        match earlier.iter().find(clashes).or(earlier.first()) {
            Some((other, other_req)) => {
                format!("{who} needs {name} {req}, but {other} needs {name} {other_req}")
            }
            None => why,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// `(name, version, dependencies)`.
    type Row<'a> = (&'a str, &'a str, &'a [(&'a str, &'a str)]);

    fn index(plugins: &[Row]) -> Index {
        let mut json = serde_json::json!({"format": 3, "plugins": {}});
        for (name, version, deps) in plugins {
            let deps: serde_json::Map<String, serde_json::Value> = deps
                .iter()
                .map(|(d, r)| (d.to_string(), (*r).into()))
                .collect();
            json["plugins"][name]["versions"][version] = serde_json::json!({
                "tier": "community", "sha256": "0".repeat(64), "key": "k", "signature": "00",
                "dependencies": deps,
            });
        }
        Index::parse(json.to_string().as_bytes()).unwrap()
    }

    fn want(name: &str) -> Want {
        Want {
            name: name.into(),
            req: VersionReq::STAR,
            upgrade: false,
            older: false,
        }
    }

    fn names(picks: &[Pick]) -> Vec<String> {
        picks
            .iter()
            .map(|p| format!("{} {}", p.name, p.version))
            .collect()
    }

    const H7: Version = Version::new(0, 5, 0);

    #[test]
    fn dependencies_come_first_at_their_newest_allowed_version() {
        let i = index(&[
            ("app", "1.0.0", &[("lib", "^1.1")]),
            ("lib", "1.0.0", &[]),
            ("lib", "1.4.0", &[("base", "^2")]),
            ("lib", "2.0.0", &[]),
            ("base", "2.1.0", &[]),
        ]);
        let picks = plan(&i, &BTreeMap::new(), &[want("app")], &H7).unwrap();
        assert_eq!(names(&picks), ["base 2.1.0", "lib 1.4.0", "app 1.0.0"]);
        assert!(picks[2].explicit && !picks[0].explicit);
    }

    #[test]
    fn an_installed_dependency_that_fits_is_kept() {
        let i = index(&[
            ("app", "1.0.0", &[("lib", "^1")]),
            ("lib", "1.0.0", &[]),
            ("lib", "1.2.0", &[]),
        ]);
        let installed = BTreeMap::from([(
            "lib".to_string(),
            Installed {
                version: Version::new(1, 0, 0),
                dependencies: BTreeMap::new(),
            },
        )]);
        let picks = plan(&i, &installed, &[want("app")], &H7).unwrap();
        assert_eq!(names(&picks), ["app 1.0.0"]);
        // Asked to upgrade: the newest.
        let up = Want {
            upgrade: true,
            ..want("lib")
        };
        assert_eq!(
            names(&plan(&i, &installed, &[up], &H7).unwrap()),
            ["lib 1.2.0"]
        );
    }

    #[test]
    fn a_kept_dependency_is_upgraded_for_a_later_tighter_requirement() {
        let i = index(&[
            ("app", "1.0.0", &[("lib", "^1"), ("util", "^1")]),
            ("util", "1.0.0", &[("lib", "^1.5")]),
            ("lib", "1.2.0", &[]),
            ("lib", "1.6.0", &[]),
            ("lib", "2.0.0", &[]),
        ]);
        let installed = BTreeMap::from([(
            "lib".to_string(),
            Installed {
                version: Version::new(1, 2, 0),
                dependencies: BTreeMap::new(),
            },
        )]);
        let picks = plan(&i, &installed, &[want("app")], &H7).unwrap();
        assert_eq!(names(&picks), ["lib 1.6.0", "util 1.0.0", "app 1.0.0"]);
        // Kept for "you", then picked again: still asked for.
        let picks = plan(&i, &installed, &[want("lib"), want("util")], &H7).unwrap();
        assert_eq!(names(&picks), ["lib 1.6.0", "util 1.0.0"]);
        assert!(picks[0].explicit);
    }

    #[test]
    fn an_update_keeps_what_other_installed_plugins_need() {
        let i = index(&[
            ("lib", "1.0.0", &[]),
            ("lib", "1.5.0", &[]),
            ("lib", "2.0.0", &[]),
        ]);
        let installed = BTreeMap::from([
            (
                "lib".to_string(),
                Installed {
                    version: Version::new(1, 0, 0),
                    dependencies: BTreeMap::new(),
                },
            ),
            (
                "app".to_string(),
                Installed {
                    version: Version::new(1, 0, 0),
                    dependencies: BTreeMap::from([(
                        "lib".into(),
                        VersionReq::parse("^1").unwrap(),
                    )]),
                },
            ),
        ]);
        let up = Want {
            upgrade: true,
            ..want("lib")
        };
        assert_eq!(
            names(&plan(&i, &installed, &[up], &H7).unwrap()),
            ["lib 1.5.0"]
        );
    }

    #[test]
    fn an_upgraded_dependency_drops_what_its_old_version_needed() {
        let i = index(&[
            ("app", "1.0.0", &[("lib", "^1")]),
            ("app", "2.0.0", &[("lib", "^2")]),
            ("lib", "1.0.0", &[("util", "^1")]),
            ("lib", "2.0.0", &[("util", "^2")]),
            ("util", "1.0.0", &[]),
            ("util", "2.0.0", &[]),
        ]);
        let one = |deps: &[(&str, &str)]| Installed {
            version: Version::new(1, 0, 0),
            dependencies: deps
                .iter()
                .map(|(d, r)| (d.to_string(), VersionReq::parse(r).unwrap()))
                .collect(),
        };
        let installed = BTreeMap::from([
            ("app".to_string(), one(&[("lib", "^1")])),
            ("lib".to_string(), one(&[("util", "^1")])),
            ("util".to_string(), one(&[])),
        ]);
        let up = Want {
            upgrade: true,
            ..want("app")
        };
        assert_eq!(
            names(&plan(&i, &installed, &[up], &H7).unwrap()),
            ["util 2.0.0", "lib 2.0.0", "app 2.0.0"]
        );
    }

    #[test]
    fn nothing_moves_to_an_older_version() {
        let i = index(&[
            ("app", "1.0.0", &[("lib", "^1")]),
            ("lib", "1.4.0", &[]),
            ("lib", "2.0.0", &[]),
        ]);
        let at = |v: &str| Installed {
            version: Version::parse(v).unwrap(),
            dependencies: BTreeMap::new(),
        };
        // The index's newest is older than the installed one: kept.
        let stale = index(&[("app", "1.0.0", &[("lib", "^1")]), ("lib", "1.4.0", &[])]);
        let installed = BTreeMap::from([("lib".to_string(), at("1.5.0"))]);
        let up = Want {
            upgrade: true,
            ..want("lib")
        };
        assert!(plan(&stale, &installed, &[up], &H7).unwrap().is_empty());
        let picks = plan(&stale, &installed, &[want("app")], &H7).unwrap();
        assert_eq!(names(&picks), ["app 1.0.0"]);
        // A dependency that needs an older one than installed: refused.
        let installed = BTreeMap::from([("lib".to_string(), at("2.0.0"))]);
        let err = plan(&i, &installed, &[want("app")], &H7).unwrap_err();
        assert_eq!(
            err,
            "app needs lib ^1, but lib 2.0.0 is installed; \
             H7 does not move a plugin to an older version"
        );
    }

    #[test]
    fn an_install_by_version_may_move_back_and_its_dependencies_may_not() {
        let i = index(&[
            ("app", "1.0.0", &[("lib", "^1")]),
            ("app", "2.0.0", &[("lib", "^1")]),
            ("lib", "1.0.0", &[]),
        ]);
        let at = |v: &str| Installed {
            version: Version::parse(v).unwrap(),
            dependencies: BTreeMap::new(),
        };
        let installed = BTreeMap::from([("app".to_string(), at("2.0.0"))]);
        let back = Want {
            req: VersionReq::parse("=1.0.0").unwrap(),
            upgrade: true,
            older: true,
            ..want("app")
        };
        let picks = plan(&i, &installed, std::slice::from_ref(&back), &H7).unwrap();
        assert_eq!(names(&picks), ["lib 1.0.0", "app 1.0.0"]);
        // Without it, the installed version stays.
        let kept = Want {
            older: false,
            ..back.clone()
        };
        let err = plan(&i, &installed, &[kept], &H7).unwrap_err();
        assert!(
            err.contains("does not move a plugin to an older version"),
            "{err}"
        );
        // Its dependency stays at the newer version it has.
        let installed = BTreeMap::from([
            ("lib".to_string(), at("1.5.0")),
            ("app".to_string(), at("2.0.0")),
        ]);
        let picks = plan(&i, &installed, &[back], &H7).unwrap();
        assert_eq!(names(&picks), ["app 1.0.0"]);
    }

    #[test]
    fn a_conflict_names_both_requirements() {
        let i = index(&[
            ("a", "1.0.0", &[("lib", "^1")]),
            ("b", "1.0.0", &[("lib", "^2")]),
            ("lib", "1.0.0", &[]),
            ("lib", "2.0.0", &[]),
        ]);
        let err = plan(&i, &BTreeMap::new(), &[want("a"), want("b")], &H7).unwrap_err();
        assert_eq!(err, "b needs lib ^2, but lib 1.0.0 was chosen");
        let err = plan(&i, &BTreeMap::new(), &[want("a"), want("lib")], &H7);
        // "you" asked for any lib: the one a chose is fine.
        assert_eq!(names(&err.unwrap()), ["lib 1.0.0", "a 1.0.0"]);
    }

    #[test]
    fn a_conflict_names_the_requirement_that_clashes() {
        let i = index(&[
            ("new", "1.0.0", &[("lib", "^1.5")]),
            ("lib", "1.2.0", &[]),
            ("lib", "1.6.0", &[]),
        ]);
        let needs = |req: &str| Installed {
            version: Version::new(1, 0, 0),
            dependencies: BTreeMap::from([("lib".into(), VersionReq::parse(req).unwrap())]),
        };
        // app sorts first and allows any lib; other is the clash.
        let installed = BTreeMap::from([
            ("app".to_string(), needs("*")),
            ("other".to_string(), needs("<1.3")),
        ]);
        let err = plan(&i, &installed, &[want("new")], &H7).unwrap_err();
        assert_eq!(err, "new needs lib ^1.5, but other needs lib <1.3");
    }

    #[test]
    fn a_missing_dependency_and_a_cycle_are_handled() {
        let i = index(&[("a", "1.0.0", &[("ghost", "^1")])]);
        let err = plan(&i, &BTreeMap::new(), &[want("a")], &H7).unwrap_err();
        assert_eq!(err, "ghost is not in the plugin index");
        let i = index(&[
            ("a", "1.0.0", &[("b", "^1")]),
            ("b", "1.0.0", &[("a", "^1")]),
        ]);
        let picks = plan(&i, &BTreeMap::new(), &[want("a")], &H7).unwrap();
        assert_eq!(names(&picks), ["b 1.0.0", "a 1.0.0"]);
    }
}
