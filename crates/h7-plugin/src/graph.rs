//! The order plugins load in: libraries before the plugins that depend on them (`[dependencies]`
//! in `plugin.toml`), names breaking ties. Pure: the manager hands it what it knows and starts the
//! waves it returns.

use std::collections::{BTreeMap, BTreeSet};

use h7_protocol::version::{Version, VersionReq};

/// A plugin that may load this round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub name: String,
    /// `[plugin] version`, `0.0.0` when absent.
    pub version: Version,
    /// Library name to requirement, as `PermissionSet.dependencies` holds them.
    pub dependencies: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoadPlan {
    /// Each wave's plugins depend only on earlier waves (or running plugins); name order inside.
    pub waves: Vec<Vec<String>>,
    /// Plugins that wait for a dependency, with what is missing (`PluginState::Blocked`).
    pub blocked: BTreeMap<String, String>,
    /// Plugins in a dependency cycle, with the cycle (`PluginState::Failed`).
    pub cycles: BTreeMap<String, String>,
}

/// `nodes`: the plugins to load. `running`: plugins already running and not reloaded, with their
/// versions; they satisfy a dependency but get no wave. `others`: known plugins that will not run
/// this round, with the reason as one phrase ("disabled", "waiting for approval", "failed").
pub fn plan(
    nodes: &[Node],
    running: &BTreeMap<String, Version>,
    others: &BTreeMap<String, String>,
) -> LoadPlan {
    let by_name: BTreeMap<&str, &Node> = nodes.iter().map(|n| (n.name.as_str(), n)).collect();
    let mut result = LoadPlan {
        cycles: cycles(&by_name),
        ..LoadPlan::default()
    };
    // Block until nothing changes: a blocked plugin blocks what needs it.
    loop {
        let mut changed = false;
        for node in by_name.values() {
            if result.cycles.contains_key(&node.name) || result.blocked.contains_key(&node.name) {
                continue;
            }
            if let Some(detail) = missing(node, &by_name, running, others, &result) {
                result.blocked.insert(node.name.clone(), detail);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    // Kahn's algorithm in waves over what is left.
    let mut placed: BTreeSet<&str> = BTreeSet::new();
    let mut left: Vec<&Node> = by_name
        .values()
        .copied()
        .filter(|n| !result.cycles.contains_key(&n.name) && !result.blocked.contains_key(&n.name))
        .collect();
    while !left.is_empty() {
        let (ready, rest): (Vec<&Node>, Vec<&Node>) = left.into_iter().partition(|n| {
            n.dependencies.keys().all(|d| {
                placed.contains(d.as_str())
                    || (running.contains_key(d) && !by_name.contains_key(d.as_str()))
            })
        });
        if ready.is_empty() {
            // Unreachable: every dependency left is a node outside any cycle and not blocked.
            for node in rest {
                result
                    .blocked
                    .insert(node.name.clone(), "needs a plugin that cannot load".into());
            }
            break;
        }
        placed.extend(ready.iter().map(|n| n.name.as_str()));
        result
            .waves
            .push(ready.iter().map(|n| n.name.clone()).collect());
        left = rest;
    }
    result
}

/// Why `node` cannot load yet, if it cannot: the first dependency (in name order) that fails.
fn missing(
    node: &Node,
    by_name: &BTreeMap<&str, &Node>,
    running: &BTreeMap<String, Version>,
    others: &BTreeMap<String, String>,
    so_far: &LoadPlan,
) -> Option<String> {
    for (dep, req) in &node.dependencies {
        if so_far.cycles.contains_key(dep) {
            return Some(format!("needs {dep}: {dep} is failed"));
        }
        if so_far.blocked.contains_key(dep) {
            return Some(format!("needs {dep}: {dep} is blocked"));
        }
        let version = match (by_name.get(dep.as_str()), running.get(dep)) {
            (Some(n), _) => n.version,
            (None, Some(v)) => *v,
            (None, None) => {
                return Some(match others.get(dep) {
                    Some(reason) => format!("needs {dep}: it is {reason}"),
                    None => format!("needs {dep} {req}: not installed"),
                });
            }
        };
        // The manifest reader already checked the requirement; an unparsable one blocks.
        let ok = VersionReq::parse(req).is_ok_and(|r| r.matches(&version));
        if !ok {
            return Some(format!("needs {dep} {req}: found {version}"));
        }
    }
    None
}

/// Every node in a cycle, with the cycle written from its smallest name.
fn cycles(by_name: &BTreeMap<&str, &Node>) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    for start in by_name.keys() {
        if found.contains_key(*start) {
            continue;
        }
        // Depth-first search for a path from `start` back to `start`, smallest names first.
        let mut stack: Vec<(&str, Vec<&str>)> = vec![(start, vec![start])];
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        while let Some((at, path)) = stack.pop() {
            let Some(node) = by_name.get(at) else {
                continue;
            };
            // Reverse, so the smallest dependency is popped first.
            for dep in node.dependencies.keys().rev() {
                if dep == start {
                    // Written from its smallest member, whichever start found it.
                    let first = path
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, n)| **n)
                        .map_or(0, |(i, _)| i);
                    let mut cycle: Vec<&str> = path
                        .iter()
                        .skip(first)
                        .chain(path.iter().take(first))
                        .copied()
                        .collect();
                    cycle.extend(cycle.first().copied());
                    let text = format!("dependency cycle: {}", cycle.join(" -> "));
                    for member in &path {
                        found
                            .entry((*member).to_string())
                            .or_insert_with(|| text.clone());
                    }
                    stack.clear();
                    break;
                }
                if by_name.contains_key(dep.as_str()) && seen.insert(dep.as_str()) {
                    let mut next = path.clone();
                    next.push(dep.as_str());
                    stack.push((dep.as_str(), next));
                }
            }
        }
    }
    found
}

/// The running plugins in load order: topological over the dependencies among them (a dependency
/// that is not running is ignored), names breaking ties. The chain of hooks follows it.
pub fn order(nodes: &[Node]) -> Vec<String> {
    let names: BTreeSet<&str> = nodes.iter().map(|n| n.name.as_str()).collect();
    let mut placed: BTreeSet<&str> = BTreeSet::new();
    let mut out = Vec::new();
    let mut left: Vec<&Node> = nodes.iter().collect();
    left.sort_by(|a, b| a.name.cmp(&b.name));
    while !left.is_empty() {
        let (ready, rest): (Vec<&Node>, Vec<&Node>) = left.into_iter().partition(|n| {
            n.dependencies
                .keys()
                .all(|d| placed.contains(d.as_str()) || !names.contains(d.as_str()))
        });
        if ready.is_empty() {
            // A cycle among running plugins cannot happen (plan refuses it); keep names.
            out.extend(rest.iter().map(|n| n.name.clone()));
            break;
        }
        placed.extend(ready.iter().map(|n| n.name.as_str()));
        out.extend(ready.iter().map(|n| n.name.clone()));
        left = rest;
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn node(name: &str, version: &str, deps: &[(&str, &str)]) -> Node {
        Node {
            name: name.into(),
            version: Version::parse(version).unwrap(),
            dependencies: deps
                .iter()
                .map(|(n, r)| (n.to_string(), r.to_string()))
                .collect(),
        }
    }

    fn none() -> BTreeMap<String, Version> {
        BTreeMap::new()
    }

    #[test]
    fn libraries_load_before_their_dependents_and_names_break_ties() {
        let nodes = [
            node("zeta", "0.0.0", &[]),
            node("app", "1.0.0", &[("mylib", "^1.2")]),
            node("mylib", "1.4.0", &[("base", "1")]),
            node("base", "1.0.0", &[]),
            node("alpha", "0.0.0", &[]),
        ];
        let plan = plan(&nodes, &none(), &BTreeMap::new());
        assert_eq!(
            plan.waves,
            vec![
                vec!["alpha".to_string(), "base".into(), "zeta".into()],
                vec!["mylib".to_string()],
                vec!["app".to_string()],
            ]
        );
        assert!(plan.blocked.is_empty() && plan.cycles.is_empty());
    }

    #[test]
    fn missing_mismatched_and_unavailable_dependencies_block_transitively() {
        let nodes = [
            node("a", "0.0.0", &[("nolib", "^1.2")]),
            node("b", "0.0.0", &[("old", "^1.2")]),
            node("old", "1.0.0", &[]),
            node("c", "0.0.0", &[("off", "*")]),
            node("d", "0.0.0", &[("a", "*")]),
            node("e", "0.0.0", &[("asking", "*")]),
        ];
        let others = BTreeMap::from([
            ("off".to_string(), "disabled".to_string()),
            ("asking".to_string(), "waiting for approval".to_string()),
        ]);
        let plan = plan(&nodes, &none(), &others);
        assert_eq!(plan.blocked["a"], "needs nolib ^1.2: not installed");
        assert_eq!(plan.blocked["b"], "needs old ^1.2: found 1.0.0");
        assert_eq!(plan.blocked["c"], "needs off: it is disabled");
        assert_eq!(plan.blocked["d"], "needs a: a is blocked");
        assert_eq!(
            plan.blocked["e"],
            "needs asking: it is waiting for approval"
        );
        assert_eq!(plan.waves, vec![vec!["old".to_string()]]);
    }

    #[test]
    fn running_plugins_satisfy_dependencies_without_a_wave() {
        let nodes = [node("app", "0.0.0", &[("mylib", "^1")])];
        let running = BTreeMap::from([("mylib".to_string(), Version::parse("1.1.0").unwrap())]);
        let plan = plan(&nodes, &running, &BTreeMap::new());
        assert_eq!(plan.waves, vec![vec!["app".to_string()]]);
        let running = BTreeMap::from([("mylib".to_string(), Version::parse("2.0.0").unwrap())]);
        assert_eq!(
            super::plan(&nodes, &running, &BTreeMap::new()).blocked["app"],
            "needs mylib ^1: found 2.0.0"
        );
    }

    #[test]
    fn a_cycle_fails_every_member_and_blocks_who_needs_it() {
        let nodes = [
            node("a", "0.0.0", &[("b", "*")]),
            node("b", "0.0.0", &[("c", "*")]),
            node("c", "0.0.0", &[("a", "*")]),
            node("self", "0.0.0", &[("self", "*")]),
            node("user", "0.0.0", &[("b", "*")]),
            node("free", "0.0.0", &[]),
        ];
        let plan = plan(&nodes, &none(), &BTreeMap::new());
        assert_eq!(plan.cycles["a"], "dependency cycle: a -> b -> c -> a");
        assert_eq!(plan.cycles["b"], "dependency cycle: a -> b -> c -> a");
        assert_eq!(plan.cycles["c"], "dependency cycle: a -> b -> c -> a");
        assert_eq!(plan.cycles["self"], "dependency cycle: self -> self");
        assert_eq!(plan.blocked["user"], "needs b: b is failed");
        assert_eq!(plan.waves, vec![vec!["free".to_string()]]);
    }

    #[test]
    fn overlapping_cycles_are_each_written_from_their_smallest_member() {
        // a <-> b, and c <-> b: c's cycle is found from c but written from b.
        let nodes = [
            node("a", "0.0.0", &[("b", "*")]),
            node("b", "0.0.0", &[("a", "*"), ("c", "*")]),
            node("c", "0.0.0", &[("b", "*")]),
        ];
        let plan = plan(&nodes, &none(), &BTreeMap::new());
        assert_eq!(plan.cycles["a"], "dependency cycle: a -> b -> a");
        assert_eq!(plan.cycles["b"], "dependency cycle: a -> b -> a");
        assert_eq!(plan.cycles["c"], "dependency cycle: b -> c -> b");
    }

    #[test]
    fn order_sorts_running_plugins_topologically() {
        let nodes = [
            node("app", "0.0.0", &[("lib", "*")]),
            node("lib", "1.0.0", &[]),
            node("aaa", "0.0.0", &[]),
            node("dangling", "0.0.0", &[("gone", "*")]),
        ];
        assert_eq!(order(&nodes), ["aaa", "dangling", "lib", "app"]);
    }
}
