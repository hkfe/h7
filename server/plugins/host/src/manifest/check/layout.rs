//! The fixed folder layout of a schema-3 plugin (spec §13.1):
//!
//! ```text
//! plugin.toml  README.md  CHANGELOG.md
//! src/init.luau  src/*.luau  (src/exports.luau only with [exports])
//! tests/*.spec.luau  tests/snapshots/*.txt
//! assets/*.png|*.gif
//! backends/*.toml  models/*.toml   (plugin API v3 V2.8: data only)
//! ```
//!
//! plus the tool dotfiles and the OS metadata files that are never packaged.
//! Anything else is refused.

use std::path::Path;

use h7_errors::codes;

use crate::backends::{MODELS_DIR, MODELS_SCOPE, PRESET_SCOPE, PRESETS_DIR, Shipped};
use crate::manifest::Manifest;
use crate::manifest::problem::Problem;

/// The largest screenshot, and all of them together.
const MAX_ASSET: u64 = 2 << 20;
const MAX_ASSETS: u64 = 8 << 20;
/// The largest source file; the lints read only files up to this size.
pub(super) const MAX_SOURCE: u64 = 1 << 20;

/// Root files that must be there.
const REQUIRED_FILES: &[&str] = &["plugin.toml", "README.md", "CHANGELOG.md"];
/// Root files for tools: allowed, never packaged. `.h7-fork.toml` is
/// where `h7 plugin fork` records a fork's upstream.
const TOOL_FILES: &[&str] = &[
    ".luaurc",
    ".gitignore",
    ".stylua.toml",
    "selene.toml",
    crate::host::FORK_FILE,
];
/// Root folders for tools: allowed and not looked into, never packaged.
/// `.git` may also be a file (a worktree or a submodule). `types` holds
/// the editor types `h7 plugin types` writes.
const TOOL_DIRS: &[&str] = &[".vscode", ".git", "types"];
/// Empty-folder markers git needs: allowed in `assets/`, never packaged.
const MARKERS: &[&str] = &[".gitkeep", ".keep"];
/// Files Finder and Explorer write on their own: skipped in every folder,
/// never packaged.
const OS_JUNK: &[&str] = &[".DS_Store", "Thumbs.db", "desktop.ini"];

/// One entry of a folder.
struct Entry {
    name: String,
    dir: bool,
    link: bool,
    size: u64,
}

fn entries(dir: &Path) -> Option<Vec<Entry>> {
    let mut out: Vec<Entry> = (std::fs::read_dir(dir).ok()?.flatten())
        .filter_map(|e| {
            let meta = std::fs::symlink_metadata(e.path()).ok()?;
            let name = e.file_name().to_string_lossy().into_owned();
            if meta.is_file() && OS_JUNK.iter().any(|j| j.eq_ignore_ascii_case(&name)) {
                return None;
            }
            Some(Entry {
                name,
                dir: meta.is_dir(),
                link: meta.file_type().is_symlink(),
                size: meta.len(),
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Some(out)
}

struct Layout<'a> {
    m: &'a Manifest,
    out: Vec<Problem>,
}

impl Layout<'_> {
    fn bad(&mut self, message: String) {
        self.out
            .push(Problem::core(&self.m.name, codes::CHECK_LAYOUT, message));
    }

    fn extra(&mut self, path: &str, e: &Entry) {
        let what = if e.dir { "folder" } else { "file" };
        self.bad(format!(
            "{path} is not part of a plugin's layout; remove the {what}"
        ));
    }

    /// False, with a problem, for a link.
    fn plain(&mut self, path: &str, e: &Entry) -> bool {
        if e.link {
            self.bad(format!(
                "{path} is a link; a plugin holds only plain files and folders"
            ));
        }
        !e.link
    }
}

/// Every layout problem of the plugin folder `dir`.
pub(crate) fn check(dir: &Path, m: &Manifest) -> Vec<Problem> {
    let mut l = Layout { m, out: Vec::new() };
    let Some(root) = entries(dir) else {
        l.bad(format!("cannot read the folder {}", dir.display()));
        return l.out;
    };
    for name in REQUIRED_FILES {
        if !root.iter().any(|e| e.name == *name && !e.dir) {
            l.bad(format!("{name} is missing"));
        }
    }
    for e in &root {
        if !l.plain(&e.name, e) {
            continue;
        }
        let name = e.name.as_str();
        match (name, e.dir) {
            ("src", true) => src(&mut l, &dir.join("src")),
            ("tests", true) => tests(&mut l, &dir.join("tests")),
            ("assets", true) => assets(&mut l, &dir.join("assets")),
            (PRESETS_DIR, true) => data(&mut l, dir, PRESETS_DIR),
            (MODELS_DIR, true) => data(&mut l, dir, MODELS_DIR),
            ("init.luau", false) => l.bad(
                "init.luau at the root is the old layout; the entry point is src/init.luau \
                 (`h7 plugin migrate` moves it)"
                    .into(),
            ),
            (n, false) if REQUIRED_FILES.contains(&n) || TOOL_FILES.contains(&n) => {}
            (n, true) if TOOL_DIRS.contains(&n) => {}
            (".git", false) => {}
            _ => l.extra(name, e),
        }
    }
    if !root.iter().any(|e| e.name == "src" && e.dir) {
        l.bad("src/init.luau is missing".into());
    }
    if !root.iter().any(|e| e.name == "tests" && e.dir) {
        l.bad("tests/ is missing; a plugin has at least one tests/*.spec.luau".into());
    }
    if wants_screenshot(m) && !root.iter().any(|e| e.name == "assets" && e.dir) {
        l.bad("assets/ is missing; a plugin that uses UI has at least one screenshot".into());
    }
    shipped(&mut l, dir);
    l.out
}

/// `backends/` or `models/`: TOML files only, read by H7's own parsers.
/// A Luau file there is refused: a backend is data, never code.
fn data(l: &mut Layout<'_>, dir: &Path, sub: &str) {
    for e in &entries(&dir.join(sub)).unwrap_or_default() {
        let path = format!("{sub}/{}", e.name);
        if !l.plain(&path, e) {
            continue;
        }
        if !e.dir && e.name.ends_with(".luau") {
            l.bad(format!(
                "{path}: {sub}/ holds only .toml data; a plugin cannot add a backend with code"
            ));
        } else if e.dir || !e.name.ends_with(".toml") {
            l.extra(&path, e);
        }
    }
}

/// The presets and model lists, read as the host reads them, and the
/// scope each needs.
fn shipped(l: &mut Layout<'_>, dir: &Path) {
    match Shipped::read(dir) {
        Err(problems) => {
            for p in problems {
                l.bad(p);
            }
        }
        Ok(s) if !s.is_empty() => {
            let tools = crate::catalog::uses(l.m, h7_services_api::registry::GRANTS)
                .map(|u| u.tools)
                .unwrap_or_default();
            if !s.presets.is_empty() && !tools.contains(PRESET_SCOPE) {
                l.bad(format!(
                    "{PRESETS_DIR}/ holds presets; declare backends with scopes = [\"preset\"] \
                     (the person is asked before a preset runs)"
                ));
            }
            if !s.models.is_empty() && !tools.contains(MODELS_SCOPE) {
                l.bad(format!(
                    "{MODELS_DIR}/ holds model lists; declare the backends service \
                     (backends = {{ version = \"^1\" }})"
                ));
            }
        }
        Ok(_) => {}
    }
}

fn wants_screenshot(m: &Manifest) -> bool {
    m.services.contains_key("ui")
}

fn src(l: &mut Layout<'_>, dir: &Path) {
    let list = entries(dir).unwrap_or_default();
    for e in &list {
        let path = format!("src/{}", e.name);
        if !l.plain(&path, e) {
            continue;
        }
        if e.dir {
            l.bad(format!(
                "{path}/ is a subfolder; modules sit directly in src/"
            ));
        } else if !e.name.ends_with(".luau") {
            l.extra(&path, e);
        } else if !module_name(&e.name) {
            l.bad(format!(
                "{path}: a module's name is letters, digits, `_` and `-`, then .luau"
            ));
        } else if e.name == "exports.luau" && l.m.exports.is_none() {
            l.bad("src/exports.luau is only for a plugin with [exports]".into());
        } else if e.size > MAX_SOURCE {
            l.bad(format!(
                "{path} is over {} KiB, too large to check; split it into smaller modules",
                MAX_SOURCE >> 10
            ));
        }
    }
    let has = |name: &str| list.iter().any(|e| e.name == name && !e.dir && !e.link);
    if !has("init.luau") {
        l.bad("src/init.luau is missing".into());
    }
    if l.m.exports.is_some() && !has("exports.luau") {
        l.bad("[exports] needs src/exports.luau with `export type Exports = {...}`".into());
    }
}

/// Whether `name` is a module file name the lints read and print:
/// `[A-Za-z0-9_-]+.luau`.
pub(super) fn module_name(name: &str) -> bool {
    name.strip_suffix(".luau").is_some_and(|stem| {
        !stem.is_empty()
            && stem
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    })
}

fn tests(l: &mut Layout<'_>, dir: &Path) {
    let list = entries(dir).unwrap_or_default();
    let mut specs = 0;
    for e in &list {
        let path = format!("tests/{}", e.name);
        if !l.plain(&path, e) {
            continue;
        }
        match (e.name.as_str(), e.dir) {
            ("snapshots", true) => snapshots(l, &dir.join("snapshots")),
            (n, false) if n.ends_with(".spec.luau") => specs += 1,
            _ => l.extra(&path, e),
        }
    }
    if specs == 0 {
        l.bad("tests/ has no *.spec.luau; a plugin has at least one spec".into());
    }
}

fn snapshots(l: &mut Layout<'_>, dir: &Path) {
    for e in &entries(dir).unwrap_or_default() {
        let path = format!("tests/snapshots/{}", e.name);
        if l.plain(&path, e) && (e.dir || !e.name.ends_with(".txt")) {
            l.extra(&path, e);
        }
    }
}

fn assets(l: &mut Layout<'_>, dir: &Path) {
    let mut images = 0;
    let mut total = 0u64;
    for e in &entries(dir).unwrap_or_default() {
        let path = format!("assets/{}", e.name);
        if !l.plain(&path, e) || (!e.dir && MARKERS.contains(&e.name.as_str())) {
            continue;
        }
        let image = !e.dir && (e.name.ends_with(".png") || e.name.ends_with(".gif"));
        if !image {
            l.extra(&path, e);
            continue;
        }
        images += 1;
        total += e.size;
        if e.size > MAX_ASSET {
            l.bad(format!(
                "{path} is {} KiB; a screenshot is at most {} KiB",
                e.size >> 10,
                MAX_ASSET >> 10
            ));
        }
    }
    if total > MAX_ASSETS {
        l.bad(format!(
            "assets/ holds {} KiB; the screenshots are at most {} KiB together",
            total >> 10,
            MAX_ASSETS >> 10
        ));
    }
    if images == 0 && wants_screenshot(l.m) {
        l.bad(
            "assets/ has no .png or .gif; a plugin that uses UI has at least one screenshot".into(),
        );
    }
}
