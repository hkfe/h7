//! The plugins of one runtime, checked together.

use std::collections::{BTreeMap, BTreeSet};

use h7_errors::codes;

use crate::manifest::problem::{Fix, Problem};
use crate::manifest::{Manifest, Origin};

/// What [`check_set`] found.
#[derive(Debug, Clone, Default)]
pub struct SetCheck {
    /// The plugins that may load, in the order to load them: each after
    /// the plugins it needs, otherwise by name.
    pub order: Vec<String>,
    /// The plugins that may not load, with why. A plugin whose dependency
    /// is blocked is blocked too (`h7/dep_blocked`).
    pub blocked: BTreeMap<String, Vec<Problem>>,
}

/// Checks the plugins of one runtime: the plugin API (`api`), the H7
/// version (`h7`), dependencies, conflicts and cycles.
///
/// When two entries have the same name, the later one is the one that
/// loads (a dev folder replaces an installed plugin), so pass them in
/// load order. Of two conflicting plugins, the one whose name sorts later
/// is blocked.
pub fn check_set(
    set: &[(&Manifest, &Origin)],
    api: &semver::Version,
    h7: &semver::Version,
) -> SetCheck {
    let mut plugins: BTreeMap<&str, &Manifest> = BTreeMap::new();
    for (m, _) in set {
        plugins.insert(m.name.as_str(), m);
    }
    let mut blocked: BTreeMap<String, Vec<Problem>> = BTreeMap::new();
    let mut block = |name: &str, p: Problem| blocked.entry(name.to_string()).or_default().push(p);
    // A plugin for another API never loads: its version does not matter to
    // the plugins that need it (a required one is blocked as it is, an
    // optional one is not waited for).
    let no_api: BTreeSet<&str> = (plugins.iter())
        .filter(|(_, m)| !m.h7.api.matches(api))
        .map(|(n, _)| *n)
        .collect();

    for (name, m) in &plugins {
        if let Some(p) = no_api.contains(name).then(|| api_old(m)).flatten() {
            block(name, p);
        } else if no_api.contains(name) {
            // Schema 3 has no [h7] api: its schema sets the API.
            let key = if m.schema >= 3 {
                vec!["schema".into()]
            } else {
                vec!["h7".into(), "api".into()]
            };
            block(
                name,
                Problem::core(
                    name,
                    codes::legacy::API_MISMATCH,
                    format!("{name} needs plugin API {}; this H7 has {api}", m.h7.api),
                )
                .with_key(key),
            );
        }
        if let Some(min) = m.h7.min.as_ref().filter(|min| cmp_release(h7, min).is_lt()) {
            block(
                name,
                Problem::core(
                    name,
                    codes::legacy::H7_TOO_OLD,
                    format!("{name} needs H7 {min} or newer; this is {h7}"),
                )
                .with_key(vec!["h7".into(), "min".into()]),
            );
        }
        for (dep, d) in &m.dependencies {
            let key = vec!["dependencies".to_string(), dep.clone()];
            match plugins.get(dep.as_str()) {
                None if d.optional => {}
                None => block(
                    name,
                    Problem::core(
                        name,
                        codes::legacy::DEP_MISSING,
                        format!("{name} needs {dep} ({}), which is not installed", d.req),
                    )
                    .with_key(key)
                    .with_fix(Fix::Install(dep.clone())),
                ),
                Some(_) if no_api.contains(dep.as_str()) => {}
                Some(other) if !d.req.matches(&other.version) => block(
                    name,
                    Problem::core(
                        name,
                        codes::legacy::DEP_VERSION,
                        format!(
                            "{name} needs {dep} {}; {} is installed",
                            d.req, other.version
                        ),
                    )
                    .with_key(key)
                    .with_fix(Fix::Update(dep.clone())),
                ),
                Some(_) => {}
            }
        }
    }

    // Required dependencies form the graph; cycles are blocked.
    let edges = |m: &Manifest| -> Vec<String> {
        (m.dependencies.iter())
            .filter(|(dep, _)| plugins.contains_key(dep.as_str()))
            .map(|(dep, _)| dep.clone())
            .collect()
    };
    for cycle in cycles(&plugins, &edges) {
        let text = cycle.join(", ");
        for name in &cycle {
            blocked.entry(name.clone()).or_default().push(Problem::core(
                name,
                codes::legacy::DEP_CYCLE,
                format!("{text} need each other in a cycle"),
            ));
        }
    }

    // A plugin that needs a blocked one is blocked; then conflicts
    // between the plugins still loading, and the dependents of their
    // losers.
    propagate(&plugins, &mut blocked);
    // Conflicts, either way round: the later name loses.
    let mut pairs: BTreeSet<(&str, &str, String)> = BTreeSet::new();
    for (name, m) in &plugins {
        for (other, c) in &m.conflicts {
            let Some(o) = plugins.get(other.as_str()) else {
                continue;
            };
            if other == name || !c.req.matches(&o.version) {
                continue;
            }
            let reason = c
                .reason
                .as_deref()
                .map(|r| format!(": {r}"))
                .unwrap_or_default();
            let (first, second) = if *name < other.as_str() {
                (*name, other.as_str())
            } else {
                (other.as_str(), *name)
            };
            pairs.insert((
                first,
                second,
                format!("{name} conflicts with {other}{reason}"),
            ));
        }
    }
    for (winner, loser, why) in pairs {
        // A plugin already blocked neither wins nor loses.
        if !blocked.contains_key(winner) && !blocked.contains_key(loser) {
            blocked
                .entry(loser.to_string())
                .or_default()
                .push(Problem::core(
                    loser,
                    codes::legacy::CONFLICT,
                    format!("{why}; {loser} is not loaded, {winner} is"),
                ));
        }
    }

    propagate(&plugins, &mut blocked);

    // The order: dependencies first (optional ones too, when they load),
    // otherwise by name.
    let mut order = Vec::new();
    let mut placed: BTreeSet<&str> = BTreeSet::new();
    let ready: Vec<&str> = plugins
        .keys()
        .copied()
        .filter(|n| !blocked.contains_key(*n))
        .collect();
    while placed.len() < ready.len() {
        let next = ready.iter().copied().find(|n| {
            !placed.contains(n)
                && plugins[n]
                    .dependencies
                    .keys()
                    .all(|d| placed.contains(d.as_str()) || !ready.contains(&d.as_str()))
        });
        match next {
            Some(n) => {
                placed.insert(n);
                order.push(n.to_string());
            }
            // Only optional dependencies can still form a cycle here: break
            // it by name, among the plugins whose required ones are placed.
            None => {
                let required_placed = |n: &&str| {
                    (plugins[*n].dependencies.iter())
                        .filter(|(_, d)| !d.optional)
                        .all(|(d, _)| placed.contains(d.as_str()) || !ready.contains(&d.as_str()))
                };
                let n = (ready.iter().copied())
                    .filter(|n| !placed.contains(n))
                    .find(|n| required_placed(n))
                    .or_else(|| ready.iter().copied().find(|n| !placed.contains(n)));
                if let Some(n) = n {
                    placed.insert(n);
                    order.push(n.to_string());
                }
            }
        }
    }
    SetCheck { order, blocked }
}

/// Compares versions as releases: `0.3.0-dev` counts as `0.3.0`, so a
/// development build meets its own version's floor.
pub fn cmp_release(a: &semver::Version, b: &semver::Version) -> std::cmp::Ordering {
    (a.major, a.minor, a.patch).cmp(&(b.major, b.minor, b.patch))
}

/// Why this H7 refuses `m` as plugin API 2 (contract spec 7.7): its
/// manifest says `schema = 3`. The problem names `plugin migrate`, which
/// moves it to schema 4. `None` for any other schema.
pub fn api_old(m: &Manifest) -> Option<Problem> {
    (m.schema == 3).then(|| {
        Problem::core(
            &m.name,
            codes::PLUGIN_API_OLD,
            format!(
                "{} is written for plugin API 2 (schema = 3); this H7 starts plugin API 3 \
                 (schema = 4): run h7-server plugin migrate on its folder",
                m.name
            ),
        )
        .with_key(vec!["schema".into()])
    })
}

/// The groups of plugins that need each other in a cycle (strongly
/// connected parts of the required dependencies), each sorted by name.
fn cycles(
    plugins: &BTreeMap<&str, &Manifest>,
    edges: &dyn Fn(&Manifest) -> Vec<String>,
) -> Vec<Vec<String>> {
    let required = |m: &Manifest| -> Vec<String> {
        edges(m)
            .into_iter()
            .filter(|d| m.dependencies.get(d).is_some_and(|d| !d.optional))
            .collect()
    };
    // What each plugin reaches through one or more required dependencies.
    let reach: BTreeMap<&str, BTreeSet<String>> = (plugins.iter())
        .map(|(name, m)| {
            let mut seen = BTreeSet::new();
            let mut todo = required(m);
            while let Some(n) = todo.pop() {
                if seen.insert(n.clone())
                    && let Some(next) = plugins.get(n.as_str())
                {
                    todo.extend(required(next));
                }
            }
            (*name, seen)
        })
        .collect();
    let mut groups: BTreeSet<Vec<String>> = BTreeSet::new();
    for (name, seen) in &reach {
        if !seen.contains(*name) {
            continue;
        }
        let group: Vec<String> = (seen.iter())
            .filter(|other| reach.get(other.as_str()).is_some_and(|r| r.contains(*name)))
            .cloned()
            .collect();
        groups.insert(group);
    }
    groups.into_iter().collect()
}

/// Blocks every plugin that needs a blocked one (`h7/dep_blocked`), until
/// nothing changes.
fn propagate(plugins: &BTreeMap<&str, &Manifest>, blocked: &mut BTreeMap<String, Vec<Problem>>) {
    loop {
        let mut more: Vec<(String, String)> = Vec::new();
        for (name, m) in plugins {
            if blocked.contains_key(*name) {
                continue;
            }
            if let Some((dep, _)) = m
                .dependencies
                .iter()
                .find(|(dep, d)| !d.optional && blocked.contains_key(dep.as_str()))
            {
                more.push((name.to_string(), dep.clone()));
            }
        }
        if more.is_empty() {
            break;
        }
        for (name, dep) in more {
            let p = Problem::core(
                &name,
                codes::legacy::DEP_BLOCKED,
                format!("{name} needs {dep}, which cannot load"),
            )
            .with_key(vec!["dependencies".into(), dep]);
            blocked.entry(name).or_default().push(p);
        }
    }
}
