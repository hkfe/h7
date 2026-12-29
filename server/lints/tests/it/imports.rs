#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Lint (spec 15, 18): the 0.6 import rules, CI-enforced over
//! `cargo metadata`.
//!
//! - `kernel` imports nothing above it;
//! - `store` imports only `kernel`;
//! - `services/impl` never imports a backend crate;
//! - only `backends/` names an agent;
//! - nothing but `gateway` speaks to clients;
//! - nothing skips `warden`.
//!
//! Every 0.6 crate folder is classified in `AREAS`; a new folder under
//! `server/` that is neither a 0.5 crate (`server/h7-*`, `RE_POINTED`) nor listed there
//! fails `every_core_crate_is_classified`, so a new crate is placed on
//! purpose. An exception is an `ALLOW` entry with a reviewed reason.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

/// Where a 0.6 crate sits (spec 3 and 15). Foundation is the L0 crates
/// below the kernel (Plan 11a decision 9).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Area {
    Foundation,
    Kernel,
    Store,
    Identity,
    Wire,
    Warden,
    Schema,
    StateTree,
    BackendNeutral,
    Agent,
    Service,
    System,
    Gateway,
    Commands,
    Binary,
    Lints,
}

/// 0.6 crate folders (repo-relative, `/`-separated) and their area.
/// Prefix entries end with `/` and match every crate below them.
const AREAS: &[(&str, Area)] = &[
    ("server/errors", Area::Foundation),
    ("server/config", Area::Foundation),
    ("server/trace", Area::Foundation),
    // Dev-only test helpers (proptest counts, paused clock, temp folders).
    ("server/test-support", Area::Foundation),
    ("server/lints", Area::Lints),
    ("server/kernel", Area::Kernel),
    ("server/store", Area::Store),
    ("server/identity", Area::Identity),
    ("server/wire", Area::Wire),
    // Dev-only, publish = false: seeded fault injection for nightly suites.
    ("server/wire-chaos", Area::Wire),
    ("server/warden", Area::Warden),
    ("server/services/gen/", Area::Schema),
    ("server/services/gen", Area::Schema),
    ("server/services/api", Area::Schema),
    ("server/services/host", Area::Service),
    ("server/services/impl/", Area::Service),
    ("server/services/e2e", Area::Service),
    ("server/statetree", Area::StateTree),
    ("server/backends/contract", Area::BackendNeutral),
    ("server/backends/runtime", Area::BackendNeutral),
    ("server/backends/claude", Area::Agent),
    ("server/backends/codex", Area::Agent),
    ("server/backends/acp", Area::Agent),
    ("server/backends/api", Area::Agent),
    ("server/backends/services", Area::Agent),
    ("server/plugins/", Area::System),
    ("server/placement", Area::System),
    ("server/threads", Area::System),
    ("server/gateway", Area::Gateway),
    ("server/commands", Area::Commands),
    ("server/server-06", Area::Binary),
];

/// (from crate folder, to crate folder) -> the reviewed reason the edge is
/// allowed. Keep it short.
const ALLOW: &[((&str, &str), &str)] = &[
    (
        ("server/wire-chaos", "server/wire"),
        "dev only: nightly fault injection wraps h7-wire transports; no product crate uses it",
    ),
    (
        ("server/services/impl/notify", "server/notify"),
        "spec 15: h7-notify keeps working, re-pointed at the services (until Plan 13)",
    ),
    (
        ("server/services/impl/activity", "server/discord"),
        "spec 15: h7-discord keeps working, re-pointed at the services (until Plan 13)",
    ),
    (
        ("server/server-06", "server/discord"),
        "spec 15: the binary starts the re-pointed h7-discord (its options)",
    ),
    (
        ("server/backends/codex", "server/h7-codex"),
        "dev only: tests/diff_05 checks the parser against the 0.5 one (until 0.5 crates go)",
    ),
    (
        ("server/backends/codex", "server/h7-backend"),
        "dev only: tests/diff_05 checks the parser against the 0.5 one (until 0.5 crates go)",
    ),
    (
        ("server/backends/acp", "server/h7-acp"),
        "dev only: tests/diff_05 checks the parser against the 0.5 one (until 0.5 crates go)",
    ),
    (
        ("server/backends/acp", "server/h7-backend"),
        "dev only: tests/diff_05 checks the parser against the 0.5 one (until 0.5 crates go)",
    ),
    (
        ("server/backends/claude", "server/h7-claude"),
        "dev only: tests/diff_05 checks the parser against the 0.5 one (until 0.5 crates go)",
    ),
    (
        ("server/backends/claude", "server/h7-backend"),
        "dev only: tests/diff_05 checks the parser against the 0.5 one (until 0.5 crates go)",
    ),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Normal,
    Dev,
    Build,
}

#[derive(Clone, Debug)]
struct Dep {
    to: String,
    kind: Kind,
}

#[derive(Clone, Debug)]
struct Krate {
    name: String,
    dir: String,
    deps: Vec<Dep>,
}

fn area_of(dir: &str) -> Option<Area> {
    AREAS.iter().find_map(|(prefix, area)| {
        let hit = if let Some(p) = prefix.strip_suffix('/') {
            dir.starts_with(&format!("{p}/"))
        } else {
            dir == *prefix
        };
        hit.then_some(*area)
    })
}

/// The two 0.5 crates kept and re-pointed at the services (spec 15),
/// under bare folder names. Only their `ALLOW` entries may use them.
const RE_POINTED: &[&str] = &["server/discord", "server/notify"];

/// A 0.5 crate, a client, a devtool or the protocol: not 0.6 core.
fn is_old(dir: &str) -> bool {
    dir.starts_with("server/h7-") || RE_POINTED.contains(&dir) || !dir.starts_with("server/")
}

fn allowed(from: &str, to: &str) -> bool {
    ALLOW.iter().any(|((f, t), _)| *f == from && *t == to)
}

/// What each area may use through normal and build dependencies (rules
/// I1, I2 and the layer order of spec 3). `None`: no limit beyond the
/// other rules.
fn may_use(area: Area) -> Option<&'static [Area]> {
    use Area::*;
    match area {
        Foundation => Some(&[Foundation]),
        Lints => Some(&[Foundation]),
        Kernel => Some(&[Foundation]),
        Store => Some(&[Foundation, Kernel]),
        Identity => Some(&[Foundation, Kernel]),
        Wire => Some(&[Foundation, Kernel, Identity]),
        Warden => Some(&[Foundation, Kernel, Identity, Schema]),
        Schema => Some(&[Foundation, Kernel, Identity, Warden, Schema]),
        StateTree => Some(&[Foundation, Kernel, Store, Schema]),
        BackendNeutral => Some(&[
            Foundation,
            Kernel,
            Store,
            Identity,
            Warden,
            Schema,
            BackendNeutral,
        ]),
        // Plan 7 decision 11: backends/ may use a service crate; never the reverse (I3).
        Agent => Some(&[
            Foundation,
            Kernel,
            Store,
            Identity,
            Warden,
            Schema,
            StateTree,
            Service,
            BackendNeutral,
            Agent,
        ]),
        Service => Some(&[
            Foundation, Kernel, Store, Identity, Warden, Schema, StateTree, Service,
        ]),
        System => Some(&[
            Foundation,
            Kernel,
            Store,
            Identity,
            Warden,
            Schema,
            StateTree,
            BackendNeutral,
            Service,
            System,
        ]),
        Gateway => Some(&[
            Foundation, Kernel, Store, Identity, Wire, Warden, Schema, StateTree,
        ]),
        Commands => Some(&[Foundation, Kernel, Identity, Warden, Schema]),
        Binary => None,
    }
}

const SAYS: &str = "spec 15: kernel imports nothing above it; store imports only kernel; services/impl never \
                    imports a backend crate; only backends/ names an agent; nothing but gateway speaks to \
                    clients; nothing skips warden";

/// Every rule over the crate graph. One line per problem.
fn graph_problems(crates: &[Krate]) -> Vec<String> {
    let mut out = Vec::new();
    for c in crates {
        let Some(area) = area_of(&c.dir) else {
            continue;
        };
        for d in &c.deps {
            if allowed(&c.dir, &d.to) {
                continue;
            }
            let to_area = area_of(&d.to);
            let edge = format!("{} -> {} ({:?})", c.dir, d.to, d.kind);
            // I0: the 0.6 core never builds on a 0.5 crate or the client protocol.
            if is_old(&d.to) {
                out.push(format!(
                    "{edge}: I0: a 0.6 crate depends on no 0.5 crate, client or devtool"
                ));
                continue;
            }
            let Some(to_area) = to_area else { continue };
            // I7: only devtools may depend on the binary; no 0.6 crate does.
            if to_area == Area::Binary {
                out.push(format!("{edge}: I7: nothing depends on the server binary"));
                continue;
            }
            // I1: the kernel and the L0 crates use nothing above them, tests included.
            if matches!(area, Area::Kernel | Area::Foundation)
                && !matches!(to_area, Area::Foundation)
            {
                out.push(format!("{edge}: I1: `kernel` imports nothing above it"));
                continue;
            }
            // I3: no services/* crate imports a backend crate (any kind).
            if c.dir.starts_with("server/services/")
                && matches!(to_area, Area::Agent | Area::BackendNeutral)
            {
                out.push(format!(
                    "{edge}: I3: `services/*` never imports a backend crate"
                ));
                continue;
            }
            // I4: only backends/ (and the binary that wires them) names an agent;
            // the lint crate may read any crate in its tests.
            if to_area == Area::Agent && !matches!(area, Area::Agent | Area::Binary | Area::Lints) {
                out.push(format!("{edge}: I4: only `backends/` names an agent"));
                continue;
            }
            if d.kind == Kind::Dev {
                continue;
            }
            // I5: only the gateway (and the binary) reaches clients: h7-wire and h7-gateway.
            if to_area == Area::Wire && !matches!(area, Area::Gateway | Area::Binary) {
                out.push(format!(
                    "{edge}: I5: nothing but `gateway` speaks to clients"
                ));
                continue;
            }
            if to_area == Area::Gateway && area != Area::Binary {
                out.push(format!(
                    "{edge}: I5: nothing but `gateway` speaks to clients"
                ));
                continue;
            }
            // I2 and the layer order.
            if let Some(ok) = may_use(area)
                && !ok.contains(&to_area)
            {
                let rule = if area == Area::Store {
                    "I2: `store` imports only `kernel`"
                } else {
                    "I8: layer order (spec 3)"
                };
                out.push(format!("{edge}: {rule}"));
            }
        }
        // I6: whatever reaches the wire or the gateway also holds the Warden.
        let normal = |area: Area| {
            c.deps
                .iter()
                .any(|d| d.kind == Kind::Normal && area_of(&d.to) == Some(area))
        };
        if area != Area::Wire
            && (normal(Area::Wire) || normal(Area::Gateway))
            && !normal(Area::Warden)
        {
            out.push(format!(
                "{}: I6: nothing skips `warden`: it uses h7-wire or h7-gateway without h7-warden",
                c.dir
            ));
        }
    }
    out
}

/// Folders under `server/` with a crate that is neither 0.5 nor in `AREAS`.
fn unclassified(crates: &[Krate]) -> Vec<String> {
    crates
        .iter()
        .filter(|c| c.dir.starts_with("server/") && !is_old(&c.dir) && area_of(&c.dir).is_none())
        .map(|c| {
            format!(
                "{} ({}): not in AREAS: classify it (spec 15)",
                c.dir, c.name
            )
        })
        .collect()
}

fn workspace() -> (PathBuf, Vec<Krate>) {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = Command::new(cargo)
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .current_dir(here)
        .output()
        .expect("cargo metadata runs");
    assert!(
        out.status.success(),
        "cargo metadata: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let meta: Value = serde_json::from_slice(&out.stdout).expect("cargo metadata is JSON");
    let root = PathBuf::from(meta["workspace_root"].as_str().expect("workspace_root"));
    let rel = |p: &Path| -> String {
        p.strip_prefix(&root)
            .unwrap_or(p)
            .to_string_lossy()
            .replace('\\', "/")
    };
    let mut crates = Vec::new();
    for pkg in meta["packages"].as_array().expect("packages") {
        let manifest = PathBuf::from(pkg["manifest_path"].as_str().expect("manifest_path"));
        let dir = rel(manifest.parent().expect("crate folder"));
        let mut deps = Vec::new();
        for dep in pkg["dependencies"].as_array().expect("dependencies") {
            let Some(path) = dep["path"].as_str() else {
                continue;
            };
            let kind = match dep["kind"].as_str() {
                Some("dev") => Kind::Dev,
                Some("build") => Kind::Build,
                _ => Kind::Normal,
            };
            let to = rel(Path::new(path));
            if to == dir {
                continue; // a crate's dev-dependency on itself (features for tests)
            }
            deps.push(Dep { to, kind });
        }
        crates.push(Krate {
            name: pkg["name"].as_str().expect("name").to_string(),
            dir,
            deps,
        });
    }
    (root, crates)
}

// ---------------------------------------------------------------- sources

/// Non-test source lines of a crate: `src/**/*.rs` is read; files named
/// `tests.rs`, `//` comment lines and the body of each `#[cfg(test)] mod`
/// are not (`tests/`, `benches/` and `examples/` are outside `src/`).
fn source_lines(dir: &Path) -> Vec<(String, usize, String)> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs")
                && p.file_name().is_some_and(|n| n != "tests.rs")
            {
                out.push(p);
            }
        }
    }
    let mut files = Vec::new();
    walk(&dir.join("src"), &mut files);
    files.sort();
    let mut out = Vec::new();
    for f in files {
        let Ok(text) = std::fs::read_to_string(&f) else {
            continue;
        };
        let name = f.to_string_lossy().replace('\\', "/");
        out.extend(
            code_lines(&text)
                .into_iter()
                .map(|(n, l)| (name.clone(), n, l)),
        );
    }
    out
}

/// The non-test lines of one file, numbered from 1: `//` comment lines and
/// each `#[cfg(test)] mod` (its brace-balanced body, or `mod x;`) are left
/// out; code after a test module is kept.
fn code_lines(text: &str) -> Vec<(usize, String)> {
    /// Open braces minus close braces in the code part of a line.
    fn depth_of(code: &str) -> i64 {
        code.matches('{').count() as i64 - code.matches('}').count() as i64
    }
    let mut out = Vec::new();
    // Inside a test module: Some(depth), where depth counts open braces and
    // 0 means its `{` is not seen yet.
    let mut skip: Option<i64> = None;
    // A `#[cfg(test)]` was seen and its item has not started yet.
    let mut pending = false;
    for (i, line) in text.lines().enumerate() {
        let code = strip_comment(line);
        if let Some(depth) = skip {
            let opened = depth > 0 || code.contains('{');
            let depth = depth + depth_of(code);
            // The body closed, or `mod tests;` split over lines ended.
            let done = if opened {
                depth <= 0
            } else {
                code.trim_end().ends_with(';')
            };
            skip = (!done).then_some(depth);
            continue;
        }
        let t = line.trim_start();
        let mut item = t;
        if let Some(rest) = t.strip_prefix("#[cfg(test)]") {
            pending = true;
            item = rest.trim_start();
        }
        if pending {
            if item.is_empty() || item.starts_with("#[") {
                continue;
            }
            pending = false;
            let item_code = strip_comment(item);
            let bare = item_code.strip_prefix("pub ").unwrap_or(item_code);
            if bare.starts_with("mod ") {
                let depth = depth_of(item_code);
                skip = if item_code.contains('{') {
                    (depth > 0).then_some(depth)
                } else if item_code.trim_end().ends_with(';') {
                    None
                } else {
                    Some(0)
                };
                continue;
            }
        }
        if t.starts_with("//") {
            continue;
        }
        out.push((i + 1, line.to_string()));
    }
    out
}

/// The code part of a line: everything before a `//` that is outside a
/// string or char literal, so `"https://..."` stays code.
fn strip_comment(line: &str) -> &str {
    let b = line.as_bytes();
    let mut i = 0;
    let mut in_str = false;
    while i < b.len() {
        match (in_str, b[i]) {
            (true, b'\\') => i += 1,
            (true, b'"') => in_str = false,
            (false, b'"') => in_str = true,
            // A char literal: '\'' or '\\' or '"'.
            (false, b'\'') if b.get(i + 1) == Some(&b'\\') && b.get(i + 3) == Some(&b'\'') => {
                i += 3
            }
            (false, b'\'') if b.get(i + 2) == Some(&b'\'') => i += 2,
            (false, b'/') if b.get(i + 1) == Some(&b'/') => return &line[..i],
            _ => {}
        }
        i += 1;
    }
    line
}

/// Lowercase agent names no core crate outside `backends/` may spell.
const AGENTS: &[&str] = &["claude", "codex", "anthropic", "openai", "gemini"];
const ALLOW_AGENT: &str = "h7-lint: allow(agent-name)";

/// I4 at the source level: outside `backends/` (and the binary), no
/// non-comment source line names an agent. A line may carry
/// `// h7-lint: allow(agent-name) <why>`.
fn agent_name_problems(lines: &[(String, usize, String)]) -> Vec<String> {
    lines
        .iter()
        .filter(|(_, _, l)| !l.contains(ALLOW_AGENT))
        .filter_map(|(f, n, l)| {
            let code = strip_comment(l).to_ascii_lowercase();
            AGENTS.iter().find(|a| code.contains(*a)).map(|a| {
                format!("{f}:{n}: I4: names the agent `{a}`; only `backends/` names an agent")
            })
        })
        .collect()
}

/// I6 at the source level: only `h7-warden` implements the kernel's `Gate`,
/// so the router's gate is always the Warden.
fn gate_problems(lines: &[(String, usize, String)]) -> Vec<String> {
    lines
        .iter()
        .filter(|(_, _, l)| implements_gate(strip_comment(l)))
        .map(|(f, n, _)| {
            format!("{f}:{n}: I6: nothing skips `warden`: only h7-warden implements `Gate`")
        })
        .collect()
}

/// Whether `code` is an impl header whose trait is `Gate` (any path, any
/// arguments): `impl Gate<B> for X`, `impl<P> k::gate::Gate<P> for Y<P>`.
/// Taking a gate (`impl<G: Gate<B>> Router<G>`, `gate: impl Gate<B>`,
/// `where G: Gate<B>`) is not implementing one.
fn implements_gate(code: &str) -> bool {
    let t = code.trim_start();
    let t = t.strip_prefix("unsafe ").map_or(t, str::trim_start);
    let Some(rest) = t.strip_prefix("impl") else {
        return false;
    };
    // Skip the impl's own generic parameters, `<...>` balanced.
    let rest = if let Some(params) = rest.strip_prefix('<') {
        let mut depth = 1;
        let mut end = None;
        for (i, ch) in params.char_indices() {
            match ch {
                '<' => depth += 1,
                '>' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(i + 1);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(end) = end else { return false };
        &params[end..]
    } else if rest.starts_with(char::is_whitespace) {
        rest
    } else {
        return false;
    };
    // The trait is what comes before ` for ` at angle depth 0.
    let mut depth = 0i32;
    let mut trait_end = None;
    for (i, ch) in rest.char_indices() {
        match ch {
            '<' => depth += 1,
            '>' => depth -= 1,
            '{' => break,
            _ if depth == 0 && rest[i..].starts_with(" for ") => {
                trait_end = Some(i);
                break;
            }
            _ => {}
        }
    }
    let Some(trait_end) = trait_end else {
        return false;
    };
    let path = rest[..trait_end].trim();
    let path = path.split('<').next().unwrap_or(path).trim_end();
    path.rsplit("::").next() == Some("Gate")
}

// ---------------------------------------------------------------- the lints

#[test]
fn every_core_crate_is_classified() {
    let (_, crates) = workspace();
    let bad = unclassified(&crates);
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn core_crates_follow_the_import_rules() {
    let (_, crates) = workspace();
    let bad = graph_problems(&crates);
    assert!(bad.is_empty(), "{SAYS}\n{}", bad.join("\n"));
}

#[test]
fn only_backends_name_an_agent() {
    let (root, crates) = workspace();
    let mut bad = Vec::new();
    for c in &crates {
        match area_of(&c.dir) {
            None | Some(Area::Agent | Area::BackendNeutral | Area::Binary | Area::Lints) => {}
            Some(_) => bad.extend(agent_name_problems(&source_lines(&root.join(&c.dir)))),
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn only_the_warden_is_a_gate() {
    let (root, crates) = workspace();
    let mut bad = Vec::new();
    for c in &crates {
        match area_of(&c.dir) {
            // The kernel defines `Gate` (and may forward it through `Arc`).
            None | Some(Area::Warden | Area::Kernel | Area::Lints) => {}
            Some(_) => bad.extend(gate_problems(&source_lines(&root.join(&c.dir)))),
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

// ---------------------------------------------------------------- the rules' own tests

fn k(dir: &str, deps: &[(&str, Kind)]) -> Krate {
    Krate {
        name: dir.rsplit('/').next().unwrap().to_string(),
        dir: dir.to_string(),
        deps: deps
            .iter()
            .map(|(to, kind)| Dep {
                to: to.to_string(),
                kind: *kind,
            })
            .collect(),
    }
}

fn rules_of(crates: &[Krate]) -> BTreeSet<String> {
    graph_problems(crates)
        .iter()
        .map(|p| p.split(": ").nth(1).unwrap().to_string())
        .collect()
}

#[test]
fn each_rule_catches_its_edge() {
    use Kind::*;
    let cases: &[(Krate, &str)] = &[
        (k("server/kernel", &[("server/store", Dev)]), "I1"),
        (k("server/kernel", &[("server/warden", Normal)]), "I1"),
        (k("server/errors", &[("server/kernel", Normal)]), "I1"),
        (k("server/store", &[("server/warden", Normal)]), "I2"),
        (
            k(
                "server/services/impl/files",
                &[("server/backends/runtime", Dev)],
            ),
            "I3",
        ),
        (
            k(
                "server/services/impl/files",
                &[("server/backends/claude", Normal)],
            ),
            "I3",
        ),
        (
            k("server/services/gen", &[("server/backends/runtime", Dev)]),
            "I3",
        ),
        (
            k("server/services/api", &[("server/backends/contract", Dev)]),
            "I3",
        ),
        (
            k("server/services/api", &[("server/backends/codex", Normal)]),
            "I3",
        ),
        (
            k("server/plugins/host", &[("server/backends/codex", Normal)]),
            "I4",
        ),
        (
            k("server/gateway", &[("server/backends/claude", Dev)]),
            "I4",
        ),
        (
            k(
                "server/services/impl/files",
                &[("server/wire", Normal), ("server/warden", Normal)],
            ),
            "I5",
        ),
        (
            k(
                "server/commands",
                &[("server/gateway", Normal), ("server/warden", Normal)],
            ),
            "I5",
        ),
        (k("server/statetree", &[("server/h7-core", Normal)]), "I0"),
        (k("server/commands", &[("protocol/rust", Normal)]), "I0"),
        (k("server/commands", &[("server/server-06", Normal)]), "I7"),
        (k("server/statetree", &[("server/warden", Normal)]), "I8"),
    ];
    for (krate, rule) in cases {
        let got = rules_of(std::slice::from_ref(krate));
        assert_eq!(got, BTreeSet::from([rule.to_string()]), "{krate:?}");
    }
}

#[test]
fn the_wire_without_the_warden_is_refused() {
    let gw = k("server/gateway", &[("server/wire", Kind::Normal)]);
    assert!(graph_problems(&[gw]).iter().any(|p| p.contains("I6")));
    let ok = k(
        "server/gateway",
        &[
            ("server/wire", Kind::Normal),
            ("server/warden", Kind::Normal),
        ],
    );
    assert!(graph_problems(&[ok]).is_empty());
}

#[test]
fn the_binary_may_wire_everything() {
    use Kind::*;
    let bin = k(
        "server/server-06",
        &[
            ("server/wire", Normal),
            ("server/warden", Normal),
            ("server/gateway", Normal),
            ("server/backends/claude", Normal),
            ("server/kernel", Normal),
        ],
    );
    assert!(graph_problems(&[bin]).is_empty());
}

#[test]
fn only_the_re_pointed_notify_and_discord_may_use_0_5_crates() {
    use Kind::*;
    assert!(
        graph_problems(&[k(
            "server/services/impl/notify",
            &[("server/notify", Normal)]
        )])
        .is_empty()
    );
    assert!(
        graph_problems(&[k(
            "server/services/impl/activity",
            &[("server/discord", Normal)]
        )])
        .is_empty()
    );
    assert!(graph_problems(&[k("server/server-06", &[("server/discord", Normal)])]).is_empty());
    let i0 = BTreeSet::from(["I0".to_string()]);
    assert_eq!(
        rules_of(&[k(
            "server/services/impl/notify",
            &[("server/h7-core", Normal)]
        )]),
        i0
    );
    assert_eq!(
        rules_of(&[k(
            "server/services/impl/files",
            &[("server/notify", Normal)]
        )]),
        i0
    );
    assert_eq!(
        rules_of(&[k("server/server-06", &[("server/notify", Normal)])]),
        i0
    );
}

#[test]
fn a_new_core_folder_must_be_classified() {
    let crates = [
        k("server/mystery", &[]),
        k("server/h7-core", &[]),
        k("devtools/h7-qa", &[]),
    ];
    assert_eq!(unclassified(&crates).len(), 1);
}

#[test]
fn source_rules_skip_comments_and_allow_markers() {
    let line = |l: &str| vec![("x.rs".to_string(), 1, l.to_string())];
    assert_eq!(agent_name_problems(&line("let b = \"claude\";")).len(), 1);
    assert!(agent_name_problems(&line("let b = 1; // Claude Task agents")).is_empty());
    assert!(
        agent_name_problems(&line(
            "let b = \"codex\"; // h7-lint: allow(agent-name) fixture"
        ))
        .is_empty()
    );
    assert_eq!(
        gate_problems(&line("impl Gate<Body> for AllowAll {")).len(),
        1
    );
    assert_eq!(
        gate_problems(&line("impl<P> h7_kernel::gate::Gate<P> for Mine<P> {")).len(),
        1
    );
    assert!(gate_problems(&line("let g: Arc<dyn Gate<Body>> = gate;")).is_empty());
    // Taking a gate is not implementing one.
    assert!(gate_problems(&line("fn new(gate: impl Gate<Body>) -> Self {")).is_empty());
    assert!(gate_problems(&line("impl<G: Gate<Body>> Router<G> {")).is_empty());
    assert!(gate_problems(&line("    where G: Gate<Body>,")).is_empty());
    assert!(gate_problems(&line("impl<G> Router<G> where G: Gate<Body> + Send {")).is_empty());
    assert!(gate_problems(&line("impl<G: Gate<Body>> Service for Router<G> {")).is_empty());
    assert!(gate_problems(&line("impl Gateway for Mine {")).is_empty());
    assert_eq!(
        gate_problems(&line("impl<G: Send> Gate<Body> for Wrap<G> {")).len(),
        1
    );
    assert_eq!(gate_problems(&line("unsafe impl Gate for Raw {")).len(), 1);
    // A URL in a string is code, not a comment.
    assert_eq!(
        agent_name_problems(&line("let u = \"https://api.openai.com/v1\";")).len(),
        1
    );
    assert_eq!(
        agent_name_problems(&line("let u = \"https://x.io\"; let a = \"anthropic\";")).len(),
        1
    );
    assert!(agent_name_problems(&line("let u = \"https://x.io/\\\"q\"; // claude")).is_empty());
    assert!(agent_name_problems(&line("let q = '\"'; // claude")).is_empty());
}

#[test]
fn test_modules_are_skipped_but_code_after_them_is_read() {
    let text = "\
fn a() {}
#[cfg(test)]
mod tests {
    fn inner() {
        let c = \"claude\";
    }
}
fn after() { let o = \"openai\"; }
#[cfg(test)] mod more { fn x() {} }
// a comment line
fn last() {}
#[cfg(test)]
mod file_tests;
fn tail() {}
#[cfg(test)]
#[allow(dead_code)]
pub mod nested {
    mod deeper { fn y() {} }
}
fn end() {}
";
    let kept = code_lines(text);
    let lines: Vec<&str> = kept.iter().map(|(_, l)| l.as_str()).collect();
    assert_eq!(
        lines,
        [
            "fn a() {}",
            "fn after() { let o = \"openai\"; }",
            "fn last() {}",
            "fn tail() {}",
            "fn end() {}"
        ]
    );
    assert_eq!(kept[1].0, 8, "line numbers stay the file's");
    let named: Vec<_> = kept
        .into_iter()
        .map(|(n, l)| ("x.rs".to_string(), n, l))
        .collect();
    assert_eq!(
        agent_name_problems(&named).len(),
        1,
        "the agent after the test module is seen"
    );
}
