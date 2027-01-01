//! What an update changes in a plugin's grant (plugin API v3 17.2): the
//! whole difference between the installed and the new build, from
//! `catalog::uses` on both manifests. An update that adds nothing
//! sensitive installs with no prompt; one that does asks for only what
//! it adds. What it drops is listed, never asked.

use std::collections::BTreeSet;

use h7_services_api::registry;
use h7_services_api::rt::{self, ParamKind};

use crate::backends::Shipped;
use crate::catalog::{self, Uses};
use crate::manifest::Manifest;

/// What one build of a plugin may do, as the diff compares it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Held {
    /// The scope tools it holds, `<key>:<scope>`.
    pub scopes: BTreeSet<String>,
    /// The `[services] net` hosts its grant holds, as the manifest says them.
    pub hosts: BTreeSet<String>,
    /// The programs its grant holds, as `<key>:<program>`.
    pub programs: BTreeSet<String>,
    /// The path params it declares, as `<key> <param> <path>`.
    pub paths: BTreeSet<String>,
    /// The hook points it declares, by schema key (`tool_check`).
    pub hooks: BTreeSet<String>,
    /// The tools it gives the agent (`[tools.<name>]`).
    pub tools: BTreeSet<String>,
    /// What it starts outside the Luau sandbox (spec 14.4): each ACP
    /// preset's program and arguments ([`Held::with_presets`]).
    pub outside_sandbox: BTreeSet<String>,
}

impl Held {
    /// What `m` holds when its grant is `uses` (`catalog::uses` on `m`).
    pub fn of(m: &Manifest, uses: &Uses) -> Held {
        let mut out = Held {
            hooks: m.hooks.keys().cloned().collect(),
            tools: m.tools.keys().cloned().collect(),
            ..Held::default()
        };
        let mut params = BTreeSet::new();
        for (key, decl) in &m.services {
            let Some(grant) = registry::grant(key) else {
                continue;
            };
            for p in grant.params {
                let values = decl.params.get(p.name).into_iter().flatten();
                match p.kind {
                    ParamKind::Programs => {
                        for v in values {
                            let tool = format!("{}:{v}", grant.key);
                            if uses.tools.contains(&tool) {
                                out.programs.insert(tool.clone());
                                params.insert(tool);
                            }
                        }
                    }
                    ParamKind::Hosts => {
                        for v in values {
                            if let Some(tool) = catalog::net_tool(v)
                                && uses.tools.contains(&tool)
                            {
                                out.hosts.insert(v.clone());
                                params.insert(tool);
                            }
                        }
                    }
                    ParamKind::Paths => {
                        out.paths
                            .extend(values.map(|v| format!("{} {} {v}", grant.key, p.name)));
                    }
                    ParamKind::EnumList | ParamKind::ToolList => {}
                }
            }
        }
        out.scopes = (uses.tools.iter())
            .filter(|t| !params.contains(*t))
            .filter(|t| catalog::scope_of_tool(t).is_some())
            .cloned()
            .collect();
        out
    }

    /// With each preset `shipped` holds, as the program and arguments it
    /// runs outside the sandbox.
    pub fn with_presets(mut self, shipped: &Shipped) -> Held {
        for p in &shipped.presets {
            let run = std::iter::once(p.program()).chain(p.args().iter().map(String::as_str));
            self.outside_sandbox
                .insert(run.collect::<Vec<_>>().join(" "));
        }
        self
    }
}

/// The difference between the installed and the new grant. Each list is
/// sorted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GrantDiff {
    pub added_scopes: Vec<String>,
    pub removed_scopes: Vec<String>,
    pub added_hosts: Vec<String>,
    pub added_programs: Vec<String>,
    pub added_paths: Vec<String>,
    pub added_hooks: Vec<String>,
    pub added_tools: Vec<String>,
    pub outside_sandbox: Vec<String>,
    /// It adds something the person must agree to: a sensitive scope
    /// (hook scopes are), one asked at install, a host, a program, a path
    /// outside the plugin's own `$data`, a hook point or something outside
    /// the sandbox.
    pub sensitive: bool,
}

fn added(old: &BTreeSet<String>, new: &BTreeSet<String>) -> Vec<String> {
    new.difference(old).cloned().collect()
}

/// Whether holding the scope `tool` needs the person's yes on update.
fn asks(tool: &str) -> bool {
    catalog::scope_of_tool(tool).is_none_or(|s| s.sensitive || s.consent == rt::Consent::Install)
}

/// Whether a path entry (`<key> <param> <path>`) is in the plugin's own
/// folder, `$data`. Only a path outside it needs a yes (spec 17.5 lists
/// what starts switched off).
fn own_data(entry: &str) -> bool {
    let path = entry.splitn(3, ' ').nth(2).unwrap_or(entry);
    path == "$data" || path.starts_with("$data/")
}

/// The scope a hook point needs, `<key>:<scope>`.
fn hook_scope(point: &str) -> Option<&'static str> {
    registry::hook(point).map(|h| h.scope)
}

/// A scope's `doc` as part of a sentence: no first capital, no last stop.
fn words(doc: &str) -> String {
    let doc = doc.trim().trim_end_matches('.');
    let mut chars = doc.chars();
    match chars.next() {
        Some(c) => c.to_lowercase().chain(chars).collect(),
        None => String::new(),
    }
}

impl GrantDiff {
    /// From the installed grant `old` to the new grant `new`.
    pub fn between(old: &Held, new: &Held) -> GrantDiff {
        let mut d = GrantDiff {
            added_scopes: added(&old.scopes, &new.scopes),
            removed_scopes: added(&new.scopes, &old.scopes),
            added_hosts: added(&old.hosts, &new.hosts),
            added_programs: added(&old.programs, &new.programs),
            added_paths: added(&old.paths, &new.paths),
            added_hooks: added(&old.hooks, &new.hooks),
            added_tools: added(&old.tools, &new.tools),
            outside_sandbox: added(&old.outside_sandbox, &new.outside_sandbox),
            sensitive: false,
        };
        d.sensitive = d.added_scopes.iter().any(|t| asks(t))
            || d.added_hooks.iter().any(|p| hook_scope(p).is_none_or(asks))
            || !d.added_hosts.is_empty()
            || !d.added_programs.is_empty()
            || d.added_paths.iter().any(|p| !own_data(p))
            || !d.outside_sandbox.is_empty();
        d
    }

    /// Nothing added and nothing removed.
    pub fn is_empty(&self) -> bool {
        self.additions().is_empty() && self.removed_scopes.is_empty()
    }

    /// What it adds, in plain words from the scope `doc`s, each once.
    pub fn additions(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut push = |w: String| {
            if !w.is_empty() && !out.contains(&w) {
                out.push(w);
            }
        };
        for t in &self.added_scopes {
            match catalog::scope_of_tool(t) {
                Some(s) => push(words(s.doc)),
                None => push(format!("use {t}")),
            }
        }
        for p in &self.added_hooks {
            match hook_scope(p).and_then(catalog::scope_of_tool) {
                Some(s) => push(words(s.doc)),
                None => push(format!("act at the {p} hook point")),
            }
        }
        for h in &self.added_hosts {
            push(format!("send requests to {h}"));
        }
        for p in &self.added_programs {
            let program = p.split_once(':').map_or(p.as_str(), |(_, v)| v);
            push(format!("run {program}"));
        }
        for p in &self.added_paths {
            let mut it = p.splitn(3, ' ');
            match (it.next(), it.next(), it.next()) {
                (Some(key), Some(param), Some(path)) => push(format!("{param} {key} in {path}")),
                _ => push(format!("use {p}")),
            }
        }
        for t in &self.added_tools {
            push(format!("give the agent the tool {t}"));
        }
        for x in &self.outside_sandbox {
            push(format!("run {x} outside the sandbox"));
        }
        out
    }

    /// What it no longer uses, in plain words.
    pub fn removals(&self) -> Vec<String> {
        (self.removed_scopes.iter())
            .map(|t| match catalog::scope_of_tool(t) {
                Some(s) => words(s.doc),
                None => t.clone(),
            })
            .collect()
    }

    /// `adds: a; b. drops: c.` for a prompt or a notice; empty when
    /// nothing changed.
    pub fn text(&self) -> String {
        let mut parts = Vec::new();
        let adds = self.additions();
        if !adds.is_empty() {
            parts.push(format!("adds: {}.", adds.join("; ")));
        }
        let drops = self.removals();
        if !drops.is_empty() {
            parts.push(format!("drops: {}.", drops.join("; ")));
        }
        parts.join(" ")
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn words_drop_the_capital_and_the_stop() {
        assert_eq!(words("Send HTTP requests."), "send HTTP requests");
        assert_eq!(words(""), "");
    }

    #[test]
    fn only_the_plugins_own_folder_is_own_data() {
        assert!(own_data("files read $data"));
        assert!(own_data("files write $data/cache"));
        assert!(!own_data("files read $workspace"));
        assert!(!own_data("files read $home/.config"));
    }

    #[test]
    fn an_empty_diff_says_nothing() {
        let d = GrantDiff::between(&Held::default(), &Held::default());
        assert!(d.is_empty() && !d.sensitive);
        assert_eq!(d.text(), "");
    }

    #[test]
    fn a_preset_runs_outside_the_sandbox_and_a_change_asks() {
        let preset = |args: &str| {
            let text = format!(
                "[backend]\nid = \"kiro\"\nname = \"Kiro\"\nkind = \"cli\"\nprotocol = \"acp\"\n\
                 [install]\nprogram = \"kiro-cli\"\nargs = {args}\n"
            );
            let shipped = Shipped::from_files([("backends/kiro.toml", text.as_bytes())]).unwrap();
            Held::default().with_presets(&shipped)
        };
        let old = preset("[\"acp\"]");
        assert_eq!(
            old.outside_sandbox,
            BTreeSet::from(["kiro-cli acp".to_string()])
        );
        assert!(GrantDiff::between(&old, &preset("[\"acp\"]")).is_empty());
        let d = GrantDiff::between(&old, &preset("[\"acp\", \"--yolo\"]"));
        assert_eq!(d.outside_sandbox, ["kiro-cli acp --yolo"]);
        assert!(d.sensitive);
        assert_eq!(
            d.text(),
            "adds: run kiro-cli acp --yolo outside the sandbox."
        );
    }
}
