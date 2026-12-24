//! `h7-server plugin pack` and `h7-server plugin publish` (`h7 plugin
//! pack`, `h7 plugin publish`, design spec 13.3 and 14.1).
//!
//! `pack [dir]` builds a plugin folder's registry build: a `.tar.gz` of
//! the fixed layout (spec 13.1) named by its SHA-256. The same files give
//! the same hash on every machine: the files go in by path, every header
//! has the same mode, owner and time, and text files are packed with LF
//! line endings, so a Windows checkout packs what CI packs. The hash is
//! of this writer's bytes (flate2 at its best level): another gzip, such
//! as Python's zlib, gives other bytes for the same files. So the index
//! builder (M9.1) and the publish gates (M9.3) must make builds with
//! `h7-server plugin pack`, not their own tar and gzip.
//!
//! `publish [dir]` opens the pull request that adds or changes
//! `plugins/<name>/` in `hkfe/h7` (decision D7), with `git` and `gh`, from
//! a clean checkout given with `--repo`. A first publish also gives the
//! plugin its `plugins/registry.toml` entry (`tier = "community"`, which
//! the index check needs) and its `.github/CODEOWNERS` line naming the
//! author (which the publish gates need), in the same commit
//! ([`register`]). `--dry-run` changes nothing: it
//! writes the build and the `index.json` entry CI would make for it
//! (unsigned: CI signs after the publish gates, spec 9.1), and prints the
//! steps a real publish runs.

use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitCode};

use sha2::{Digest, Sha256};

use super::dev::{fail, resolved, usage};
use crate::pkg::{index, keys, tarball};

/// Where plugins are published.
pub const UPSTREAM: &str = "hkfe/h7";
/// The registry data file and the code owners file, in a checkout.
pub const REGISTRY: &str = "plugins/registry.toml";
pub const CODEOWNERS: &str = ".github/CODEOWNERS";
/// The branch a publish pull request goes to.
pub const BASE: &str = "staging";

/// The largest asset, and all of them together (spec 13.1).
const ASSET_BYTES: u64 = 2 << 20;
const ASSETS_BYTES: u64 = 8 << 20;
/// The longest path a build's ustar header holds.
const PATH_BYTES: usize = 100;

/// Tool files a plugin folder may hold that are never packed (spec 13.1),
/// and the folders of a plugin kept in its own repo: `.git` (a folder, or
/// a file in a worktree), the author's `.github` CI, and the editor types
/// `h7 plugin types` writes to `.h7-types`.
const TOOL_FILES: &[&str] = &[
    ".luaurc",
    ".vscode",
    ".gitignore",
    ".stylua.toml",
    "selene.toml",
    ".git",
    ".github",
    ".h7-types",
];

/// Files the OS writes into any folder (Finder, Explorer): skipped at
/// every level, never packed and never refused.
const OS_FILES: &[&str] = &[".DS_Store", "Thumbs.db", "desktop.ini"];

const PACK_USAGE: &str = "usage: h7-server plugin pack [dir] [--out <dir>] [--json]";
const PUBLISH_USAGE: &str = "usage: h7-server plugin publish [dir] (--repo <checkout of hkfe/h7> | --dry-run [--out <dir>])";

/// A packed plugin.
#[derive(Debug)]
pub struct Packed {
    pub name: String,
    pub version: semver::Version,
    pub manifest: h7_manifest::Manifest,
    /// The files packed, by path, as packed.
    pub files: Vec<(String, Vec<u8>)>,
    /// The `.tar.gz`.
    pub build: Vec<u8>,
    /// Its SHA-256, lowercase hex.
    pub sha256: String,
}

impl Packed {
    /// The build's file name: its hash.
    pub fn file_name(&self) -> String {
        format!("{}.tar.gz", self.sha256)
    }
}

/// `h7-server plugin pack ...`.
pub fn pack(args: &[OsString]) -> ExitCode {
    let mut dir = None;
    let mut out = None;
    let mut json = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--json") => json = true,
            Some("--out") => match args.next() {
                Some(path) => out = Some(PathBuf::from(path)),
                None => return usage(PACK_USAGE),
            },
            Some(a) if a.starts_with('-') => return usage(PACK_USAGE),
            _ if dir.is_none() => dir = Some(PathBuf::from(arg)),
            _ => return usage(PACK_USAGE),
        }
    }
    let packed = match folder(dir).and_then(|dir| pack_dir(&dir).map(|p| (dir, p))) {
        Ok(packed) => packed,
        Err(e) => return fail(e),
    };
    let (dir, packed) = packed;
    let out = out.unwrap_or_else(|| default_out(&dir));
    let path = out.join(packed.file_name());
    if let Err(e) = write_file(&path, &packed.build) {
        return fail(e);
    }
    if json {
        let shown = serde_json::json!({
            "name": packed.name,
            "version": packed.version.to_string(),
            "sha256": packed.sha256,
            "path": path,
            "files": packed.files.iter().map(|(p, _)| p).collect::<Vec<_>>(),
        });
        println!("{shown}");
    } else {
        println!(
            "{} {}: {} files, sha256 {}",
            packed.name,
            packed.version,
            packed.files.len(),
            packed.sha256
        );
        println!("  wrote {}", path.display());
    }
    ExitCode::SUCCESS
}

/// `h7-server plugin publish ...`.
pub fn publish(args: &[OsString]) -> ExitCode {
    let mut dir = None;
    let (mut out, mut repo) = (None, None);
    let mut dry = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--dry-run") => dry = true,
            Some("--out") => match args.next() {
                Some(path) => out = Some(PathBuf::from(path)),
                None => return usage(PUBLISH_USAGE),
            },
            Some("--repo") => match args.next() {
                Some(path) => repo = Some(PathBuf::from(path)),
                None => return usage(PUBLISH_USAGE),
            },
            Some(a) if a.starts_with('-') => return usage(PUBLISH_USAGE),
            _ if dir.is_none() => dir = Some(PathBuf::from(arg)),
            _ => return usage(PUBLISH_USAGE),
        }
    }
    if dry == repo.is_some() || (!dry && out.is_some()) {
        return usage(PUBLISH_USAGE);
    }
    let (dir, packed) = match folder(dir).and_then(|dir| pack_dir(&dir).map(|p| (dir, p))) {
        Ok(packed) => packed,
        Err(e) => return fail(e),
    };
    if dry {
        let out = out.unwrap_or_else(|| {
            default_out(&dir).join(format!("h7-publish-{}-{}", packed.name, packed.version))
        });
        if let Err(e) = dry_run(&packed, &out) {
            return fail(e);
        }
        println!(
            "{} {} (sha256 {}): dry run, nothing was published",
            packed.name, packed.version, packed.sha256
        );
        println!("  wrote {}", out.join("index.json").display());
        println!(
            "  wrote {}",
            out.join("builds").join(packed.file_name()).display()
        );
        println!("a publish runs, in a clean checkout of {UPSTREAM} (--repo):");
        println!(
            "  {}  (prints your fork: <you>/<fork>)",
            fork_step().join(" ")
        );
        let (before, after) = steps(&packed, "<you>/<fork>", "<fork-url>");
        for step in &before {
            println!("  {}", step.join(" "));
        }
        println!("  (copy the packed files to plugins/{}/)", packed.name);
        println!(
            "  (a first publish: add [plugins.{0}] tier = \"community\" to {REGISTRY}, and /plugins/{0}/ @<you> to {CODEOWNERS}, <you> from: {1})",
            packed.name,
            login_step().join(" ")
        );
        println!("  git add -- {REGISTRY} {CODEOWNERS}");
        for step in &after[..after.len() - 1] {
            println!("  {}", shown_step(step));
        }
        println!(
            "  {}  (an open pull request is updated by the push; else:)",
            shown_step(&pr_step(&packed, "<you>/<fork>"))
        );
        if let Some(create) = after.last() {
            println!("  {}", shown_step(create));
        }
        return ExitCode::SUCCESS;
    }
    match real(&packed, &repo.unwrap_or_default()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}

/// `dir` (default: here), resolved.
fn folder(dir: Option<PathBuf>) -> Result<PathBuf, String> {
    let dir = dir.unwrap_or_else(|| PathBuf::from("."));
    resolved(&dir).map_err(|e| format!("cannot open {}: {e}", dir.display()))
}

/// Where a build goes without `--out`: see [`default_out_from`].
fn default_out(dir: &Path) -> PathBuf {
    let here = std::env::current_dir()
        .ok()
        .and_then(|h| resolved(&h).ok())
        .unwrap_or_default();
    default_out_from(&here, dir)
}

/// Where a build of `dir` goes without `--out`, run from `here`: here,
/// unless here is in the plugin folder (a build there would not be part
/// of its layout), then beside the folder. When that is inside a git work
/// tree, such as `plugins/` of a checkout of hkfe/h7, the build would
/// leave the checkout unclean (and stop the next publish), so it goes to
/// `h7-pack` in the temp folder instead.
fn default_out_from(here: &Path, dir: &Path) -> PathBuf {
    let out = if here.as_os_str().is_empty() || here.starts_with(dir) {
        dir.parent().map(Path::to_path_buf).unwrap_or_default()
    } else {
        here.to_path_buf()
    };
    if out.ancestors().any(|a| a.join(".git").exists()) {
        std::env::temp_dir().join("h7-pack")
    } else {
        out
    }
}

/// Packs plugin folder `dir`: its manifest must check without errors and
/// its files must be the fixed layout (spec 13.1).
pub fn pack_dir(dir: &Path) -> Result<Packed, String> {
    let (files, build) = pack_files(dir)?;
    let errors: Vec<String> = (h7_manifest::check_dir(dir).into_iter())
        .filter(|p| p.level == h7_manifest::Level::Error)
        .map(|p| format!("  {p}"))
        .collect();
    if !errors.is_empty() {
        return Err(format!(
            "{} does not check (h7 plugin check):\n{}",
            dir.display(),
            errors.join("\n")
        ));
    }
    let manifest = h7_manifest::parse_dir(dir).map_err(|problems| {
        let first = problems.first().map(|p| p.to_string()).unwrap_or_default();
        format!("{}: plugin.toml has errors: {first}", dir.display())
    })?;
    let sha256 = keys::to_hex(&Sha256::digest(&build));
    Ok(Packed {
        name: manifest.name.clone(),
        version: manifest.version.clone(),
        manifest,
        files,
        build,
        sha256,
    })
}

/// Files by path, as packed.
type Files = Vec<(String, Vec<u8>)>;

/// The files of plugin folder `dir` in the fixed layout, as packed, and
/// their `.tar.gz`. Its plugin.toml is not checked: [`pack_dir`] does.
fn pack_files(dir: &Path) -> Result<(Files, Vec<u8>), String> {
    let mut files = Vec::new();
    for rel in layout(dir)? {
        let path = dir.join(&rel);
        let bytes = fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let bytes = as_packed(&rel, bytes);
        files.push((rel, bytes));
    }
    let listed: Vec<(&str, &[u8])> = (files.iter())
        .map(|(p, b)| (p.as_str(), b.as_slice()))
        .collect();
    let build = tarball::pack(&listed);
    // What the installer reads must be what was packed.
    if tarball::unpack(&build)? != files {
        return Err("the build does not read back as packed".into());
    }
    Ok((files, build))
}

/// A text file with LF line endings; other files as they are.
fn as_packed(rel: &str, bytes: Vec<u8>) -> Vec<u8> {
    let text = [".luau", ".toml", ".md", ".txt"]
        .iter()
        .any(|ext| rel.ends_with(ext));
    if !text || !bytes.contains(&b'\r') {
        return bytes;
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut it = bytes.iter().peekable();
    while let Some(&b) = it.next() {
        if b == b'\r' && it.peek() == Some(&&b'\n') {
            continue;
        }
        out.push(b);
    }
    out
}

/// The paths of the files `dir` packs, sorted, `/`-separated: the fixed
/// layout of spec 13.1. Anything else in the folder is refused, but for
/// the tool files, which are skipped.
fn layout(dir: &Path) -> Result<Vec<String>, String> {
    let mut found = Vec::new();
    let mut problems = Vec::new();
    let mut assets = 0u64;
    for (name, kind) in entries(dir)? {
        if TOOL_FILES.contains(&name.as_str()) {
            continue;
        }
        match (name.as_str(), kind) {
            ("plugin.toml" | "README.md" | "CHANGELOG.md", Kind::File(_)) => found.push(name),
            ("init.luau", _) => problems.push(
                "init.luau is in the folder's root: run h7 plugin migrate to move it to src/"
                    .into(),
            ),
            ("src", Kind::Dir) => {
                for (file, kind) in entries(&dir.join("src"))? {
                    match kind {
                        Kind::File(_) if file.ends_with(".luau") => {
                            found.push(format!("src/{file}"));
                        }
                        _ => problems.push(format!(
                            "src/{file}: src/ holds only .luau files, with no folders"
                        )),
                    }
                }
            }
            ("tests", Kind::Dir) => {
                for (file, kind) in entries(&dir.join("tests"))? {
                    match (file.as_str(), kind) {
                        (f, Kind::File(_)) if f.ends_with(".spec.luau") => {
                            found.push(format!("tests/{file}"));
                        }
                        ("snapshots", Kind::Dir) => {
                            for (snap, kind) in entries(&dir.join("tests").join("snapshots"))? {
                                match kind {
                                    Kind::File(_) if snap.ends_with(".txt") => {
                                        found.push(format!("tests/snapshots/{snap}"));
                                    }
                                    _ => problems.push(format!(
                                        "tests/snapshots/{snap}: snapshots are .txt files"
                                    )),
                                }
                            }
                        }
                        _ => problems.push(format!(
                            "tests/{file}: tests/ holds *.spec.luau files and snapshots/"
                        )),
                    }
                }
            }
            ("assets", Kind::Dir) => {
                for (file, kind) in entries(&dir.join("assets"))? {
                    // Screenshots, and the text captures `h7 plugin play
                    // --record` writes beside them (spec 15.3).
                    let asset = [".png", ".gif", ".txt"].iter().any(|e| file.ends_with(e));
                    match kind {
                        Kind::File(size) if asset => {
                            if size > ASSET_BYTES {
                                problems.push(format!(
                                    "assets/{file} is over {} MiB",
                                    ASSET_BYTES >> 20
                                ));
                            }
                            assets += size;
                            found.push(format!("assets/{file}"));
                        }
                        _ => problems.push(format!(
                            "assets/{file}: assets/ holds .png and .gif screenshots and .txt captures"
                        )),
                    }
                }
            }
            _ => problems.push(format!("{name} is not part of a plugin folder (spec 13.1)")),
        }
    }
    if assets > ASSETS_BYTES {
        problems.push(format!("assets/ is over {} MiB in all", ASSETS_BYTES >> 20));
    }
    let old_layout = dir.join("init.luau").exists();
    for needed in ["plugin.toml", "src/init.luau", "README.md", "CHANGELOG.md"] {
        if !found.iter().any(|f| f == needed) && !(old_layout && needed == "src/init.luau") {
            problems.push(format!("{needed} is missing"));
        }
    }
    if !found
        .iter()
        .any(|f| f.starts_with("tests/") && f.ends_with(".spec.luau"))
    {
        problems.push("tests/ needs at least one *.spec.luau".into());
    }
    if let Some(long) = found.iter().find(|f| f.len() > PATH_BYTES) {
        problems.push(format!("{long}: a path may be at most {PATH_BYTES} bytes"));
    }
    if !problems.is_empty() {
        problems.sort();
        return Err(format!(
            "{} cannot be packed:\n  {}",
            dir.display(),
            problems.join("\n  ")
        ));
    }
    found.sort();
    Ok(found)
}

enum Kind {
    /// A regular file, and its size.
    File(u64),
    Dir,
    /// A link or anything else: never packed.
    Other,
}

/// The entries of `dir`, by name, but for the OS files. A name that is
/// not Unicode is an error.
fn entries(dir: &Path) -> Result<Vec<(String, Kind)>, String> {
    let read = fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    let mut out = Vec::new();
    for entry in read {
        let entry = entry.map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
        let name = (entry.file_name().into_string())
            .map_err(|n| format!("{}: a file name is not Unicode: {n:?}", dir.display()))?;
        if OS_FILES.contains(&name.as_str()) {
            continue;
        }
        let meta = fs::symlink_metadata(entry.path())
            .map_err(|e| format!("cannot read {}: {e}", entry.path().display()))?;
        let kind = if meta.is_file() {
            Kind::File(meta.len())
        } else if meta.is_dir() {
            Kind::Dir
        } else {
            Kind::Other
        };
        out.push((name, kind));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// The `index.json` CI makes for `packed` alone (spec 14.1, format 3),
/// unsigned: `key` and `signature` stay empty until CI signs the build.
pub fn index_entry(packed: &Packed) -> serde_json::Value {
    let m = &packed.manifest;
    let h7 = (m.h7.min.as_ref()).map_or_else(|| "*".to_string(), |min| format!(">={min}"));
    let dependencies: serde_json::Map<String, serde_json::Value> = (m.dependencies.iter())
        .filter(|(_, d)| !d.optional)
        .map(|(n, d)| (n.clone(), d.req.to_string().into()))
        .collect();
    serde_json::json!({
        "format": index::FORMAT,
        "plugins": {
            &packed.name: {
                "description": m.description,
                "categories": m.keywords,
                "versions": {
                    packed.version.to_string(): {
                        "tier": keys::Tier::Community.as_str(),
                        "sha256": packed.sha256,
                        "key": "",
                        "signature": "",
                        "h7": h7,
                        "dependencies": dependencies,
                    }
                }
            }
        }
    })
}

/// A dry run: `out/index.json` and `out/builds/<sha256>.tar.gz`, as the
/// index and its builds lie on h7.adam.lol.
pub fn dry_run(packed: &Packed, out: &Path) -> Result<(), String> {
    let index = serde_json::to_string_pretty(&index_entry(packed))
        .map_err(|e| format!("cannot write the index: {e}"))?;
    write_file(&out.join("builds").join(packed.file_name()), &packed.build)?;
    write_file(&out.join("index.json"), format!("{index}\n").as_bytes())
}

/// The publish branch of `packed`.
pub fn branch(packed: &Packed) -> String {
    format!("plugin/{}-{}", packed.name, packed.version)
}

/// The step that finds the user's fork of [`UPSTREAM`], making it when
/// there is none. GitHub answers with the fork that exists, whatever it
/// is named (`h7-1`, or a name the user gave it), so the step prints the
/// fork's real `owner/name`.
pub fn fork_step() -> Vec<String> {
    let forks = format!("repos/{UPSTREAM}/forks");
    [
        "gh",
        "api",
        "--method",
        "POST",
        &forks,
        "--jq",
        ".full_name",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// Where to push to `fork` (`owner/name`), by gh's `git_protocol`.
pub fn push_url(fork: &str, protocol: &str) -> String {
    if protocol.trim() == "ssh" {
        format!("git@github.com:{fork}.git")
    } else {
        format!("https://github.com/{fork}")
    }
}

/// The commands a publish runs in the checkout, pushing to `fork`
/// (`owner/name`) at `url`: those before the packed files are copied into
/// `plugins/<name>/`, then those after. The branch is made with `-C` and
/// pushed with `--force`, so a publish that failed part way runs again.
/// `git rm` clears only the files git tracks in `plugins/<name>/`: files
/// the author's gitignore hides there stay, and only the packed files are
/// added back. The last step opens the pull
/// request; [`publish_in`] skips it when [`pr_step`] finds one open.
pub fn steps(packed: &Packed, fork: &str, url: &str) -> (Vec<Vec<String>>, Vec<Vec<String>>) {
    let words = |w: &[&str]| w.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let branch = branch(packed);
    let owner = fork.split('/').next().unwrap_or(fork);
    let folder = format!("plugins/{}", packed.name);
    let title = format!("Plugins: publish {} {}", packed.name, packed.version);
    let body = format!(
        "Publishes {} {} (build sha256 {}), made with h7 plugin publish.",
        packed.name, packed.version, packed.sha256
    );
    let before = vec![
        words(&[
            "git",
            "fetch",
            &format!("https://github.com/{UPSTREAM}"),
            BASE,
        ]),
        words(&["git", "switch", "-C", &branch, "FETCH_HEAD"]),
        words(&["git", "rm", "-r", "-q", "--ignore-unmatch", "--", &folder]),
    ];
    // Each packed file is added by path with `-f`, so a pattern in the
    // author's gitignore or info/exclude cannot leave one out of the
    // commit. The deletions are already staged by `git rm`.
    let mut add = words(&["git", "add", "-f", "--"]);
    let packed_paths = packed
        .files
        .iter()
        .map(|(rel, _)| format!("{folder}/{rel}"));
    add.extend(packed_paths);
    let after = vec![
        add,
        words(&["git", "commit", "-m", &title]),
        words(&[
            "git",
            "push",
            "--force",
            url,
            &format!("HEAD:refs/heads/{branch}"),
        ]),
        words(&[
            "gh",
            "pr",
            "create",
            "--repo",
            UPSTREAM,
            "--base",
            BASE,
            "--head",
            &format!("{owner}:{branch}"),
            "--title",
            &title,
            "--body",
            &body,
        ]),
    ];
    (before, after)
}

/// The step that prints the URL of the open pull request from `fork`'s
/// publish branch, if there is one. `gh pr list --head` takes a branch
/// name only, so the owner is matched in `--jq`.
pub fn pr_step(packed: &Packed, fork: &str) -> Vec<String> {
    let owner = fork.split('/').next().unwrap_or(fork);
    let pick = format!(".[] | select(.headRepositoryOwner.login == \"{owner}\") | .url");
    [
        "gh",
        "pr",
        "list",
        "--repo",
        UPSTREAM,
        "--base",
        BASE,
        "--head",
        &branch(packed),
        "--json",
        "url,headRepositoryOwner",
        "--jq",
        &pick,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// A step as a line to read, with words that have spaces quoted.
fn shown_step(step: &[String]) -> String {
    let shown: Vec<String> = (step.iter())
        .map(|w| {
            if w.contains(' ') {
                format!("{w:?}")
            } else {
                w.clone()
            }
        })
        .collect();
    shown.join(" ")
}

/// Writes the packed files to `repo`'s `plugins/<name>/`. Other files
/// there are left alone: the `git rm` step has already cleared the ones
/// git tracks, and the ones it ignores are the author's.
pub fn place(packed: &Packed, repo: &Path) -> Result<(), String> {
    let folder = repo.join("plugins").join(&packed.name);
    for (rel, bytes) in &packed.files {
        write_file(&folder.join(rel), bytes)?;
    }
    Ok(())
}

/// The step that prints the gh user's login: the author named in
/// CODEOWNERS.
pub fn login_step() -> Vec<String> {
    ["gh", "api", "user", "--jq", ".login"]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

/// What a first publish of plugin `name` adds outside its folder in
/// checkout `repo`: its `plugins/registry.toml` entry with only `tier =
/// "community"` (the only key an author sets; `build_index.py check`
/// refuses a folder without an entry), and a `/plugins/<name>/ @<login>`
/// line in `.github/CODEOWNERS` (the gates need the author there; `login`
/// gives it, asked only when the line is missing). An entry or line that
/// is there already is kept as it is, so a republish adds nothing. A
/// checkout without either file is left alone. The files it changed, by
/// path in the checkout.
pub fn register(
    name: &str,
    repo: &Path,
    login: &mut dyn FnMut() -> Result<String, String>,
) -> Result<Vec<String>, String> {
    let mut changed = Vec::new();
    let registry = repo.join(REGISTRY);
    if let Ok(text) = fs::read_to_string(&registry) {
        let table: toml::Table = text
            .parse()
            .map_err(|e| format!("cannot read {REGISTRY}: {e}"))?;
        let listed = (table.get("plugins").and_then(toml::Value::as_table))
            .is_some_and(|plugins| plugins.contains_key(name));
        if !listed {
            write_file(&registry, with_entry(&text, name).as_bytes())?;
            changed.push(REGISTRY.to_string());
        }
    }
    let owners = repo.join(CODEOWNERS);
    if let Ok(text) = fs::read_to_string(&owners) {
        let pattern = format!("/plugins/{name}/");
        let listed = (text.lines()).any(|l| l.split_whitespace().next() == Some(pattern.as_str()));
        if !listed {
            let who = login()?;
            let who = who.trim();
            let plain =
                !who.is_empty() && (who.chars()).all(|c| c.is_ascii_alphanumeric() || c == '-');
            if !plain {
                return Err(format!(
                    "{} printed {who:?}, not a GitHub login: is gh logged in? (gh auth login)",
                    login_step().join(" ")
                ));
            }
            let line = format!("{pattern} @{who}");
            write_file(&owners, with_owner(&text, &line).as_bytes())?;
            changed.push(CODEOWNERS.to_string());
        }
    }
    Ok(changed)
}

/// `registry` (plugins/registry.toml's text) with `[plugins.<name>]` and
/// `tier = "community"` added before the first entry whose name sorts
/// after it, or at the end.
fn with_entry(registry: &str, name: &str) -> String {
    let entry = format!("[plugins.{name}]\ntier = \"community\"\n\n");
    let mut at = None;
    let mut offset = 0;
    for line in registry.split_inclusive('\n') {
        let other = (line.trim().strip_prefix("[plugins."))
            .and_then(|rest| rest.strip_suffix(']'))
            .map(|n| n.trim_matches('"'));
        if other.is_some_and(|other| !other.contains('.') && other > name) {
            at = Some(offset);
            break;
        }
        offset += line.len();
    }
    match at {
        Some(at) => format!("{}{entry}{}", &registry[..at], &registry[at..]),
        None => {
            let mut text = registry.trim_end().to_string();
            text.push_str("\n\n");
            text.push_str(entry.trim_end());
            text.push('\n');
            text
        }
    }
}

/// `owners` (CODEOWNERS' text) with `line` added after the community
/// plugins' example line (`# /plugins/<name>/ @<author>`) and the lines
/// already there, which come after the maintainers' `/plugins/` line: the
/// last matching line wins. Without the example, at the end.
fn with_owner(owners: &str, line: &str) -> String {
    let lines: Vec<&str> = owners.lines().collect();
    let community = |l: &str| {
        (l.split_whitespace().next())
            .and_then(|p| p.strip_prefix("/plugins/"))
            .is_some_and(|rest| rest.len() > 1 && rest.ends_with('/'))
    };
    let example = lines
        .iter()
        .position(|l| l.trim() == "# /plugins/<name>/ @<author>");
    let mut out: Vec<&str> = lines.clone();
    match example {
        Some(at) => {
            let mut end = at + 1;
            while end < lines.len() && community(lines[end]) {
                end += 1;
            }
            out.insert(end, line);
        }
        None => out.push(line),
    }
    let mut text = out.join("\n");
    text.push('\n');
    text
}

/// Runs a publish's commands. [`System`] runs them; tests fake them.
pub trait Shell {
    /// Runs `step` in `dir`, its output shown; an error when it fails.
    fn run(&mut self, dir: &Path, step: &[String]) -> Result<(), String>;
    /// What `words` print in `dir`; an error when it fails.
    fn output(&mut self, dir: &Path, words: &[String]) -> Result<String, String>;
}

/// The real `git` and `gh`.
pub struct System;

impl Shell for System {
    fn run(&mut self, dir: &Path, step: &[String]) -> Result<(), String> {
        println!("> {}", shown_step(step));
        let (program, args) = step.split_first().ok_or("an empty step")?;
        let done = Command::new(program)
            .args(args)
            .current_dir(dir)
            .status()
            .map_err(|e| format!("cannot run {program}: {e}"))?;
        if done.success() {
            Ok(())
        } else {
            Err(format!("{} failed ({done})", shown_step(step)))
        }
    }

    fn output(&mut self, dir: &Path, words: &[String]) -> Result<String, String> {
        let (program, args) = words.split_first().ok_or("an empty step")?;
        let done = Command::new(program)
            .args(args)
            .current_dir(dir)
            .output()
            .map_err(|e| format!("cannot run {program}: {e}"))?;
        if !done.status.success() {
            return Err(format!(
                "{} failed: {}",
                words.join(" "),
                String::from_utf8_lossy(&done.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&done.stdout).into_owned())
    }
}

/// A real publish from checkout `repo`.
fn real(packed: &Packed, repo: &Path) -> Result<(), String> {
    let repo = resolved(repo).map_err(|e| format!("cannot open {}: {e}", repo.display()))?;
    match publish_in(packed, &repo, &mut System)? {
        Some(url) => println!(
            "{} {}: the push updated the open pull request {url}; CI runs the publish gates",
            packed.name, packed.version
        ),
        None => println!(
            "{} {}: the pull request to {UPSTREAM} is open; CI runs the publish gates",
            packed.name, packed.version
        ),
    }
    Ok(())
}

/// A publish from checkout `repo` (its root, or any folder in it), its
/// commands run by `shell` in the checkout's root. The URL
/// of the pull request that was already open, if there was one: the push
/// updated it, and no new one is opened.
pub fn publish_in(
    packed: &Packed,
    repo: &Path,
    shell: &mut dyn Shell,
) -> Result<Option<String>, String> {
    let words = |w: &[&str]| w.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    // `--repo` may name a folder inside the checkout: every step runs in
    // its root, where plugins/ is. `--show-cdup` is relative (`../../`),
    // so it reads the same from every git; `--show-toplevel` is `/c/...`
    // from MSYS2 git, which a Windows path does not read.
    let cdup = shell.output(repo, &words(&["git", "rev-parse", "--show-cdup"]))?;
    let mut top = repo.to_path_buf();
    for part in Path::new(cdup.trim()).components() {
        match part {
            Component::ParentDir => {
                top.pop();
            }
            Component::CurDir => {}
            _ => {
                return Err(format!(
                    "git rev-parse --show-cdup printed {:?}: cannot find the root of {}",
                    cdup.trim(),
                    repo.display()
                ));
            }
        }
    }
    let repo = top.as_path();
    let status = shell.output(repo, &words(&["git", "status", "--porcelain"]))?;
    if !status.trim().is_empty() {
        return Err(format!(
            "{} has changes: publish needs a clean checkout of {UPSTREAM}",
            repo.display()
        ));
    }
    let fork = shell.output(repo, &fork_step())?;
    let fork = fork.trim();
    if fork.is_empty() || !fork.contains('/') {
        return Err(format!(
            "cannot find your fork of {UPSTREAM}: is gh logged in? (gh auth login)"
        ));
    }
    // gh auth login saves the protocol per host, so ask for github.com's;
    // gh falls back to the global setting. An error means https, the default.
    let protocol_step = words(&["gh", "config", "get", "git_protocol", "-h", "github.com"]);
    let protocol = shell.output(repo, &protocol_step).unwrap_or_default();
    let (before, after) = steps(packed, fork, &push_url(fork, &protocol));
    let branch = branch(packed);
    // Where the undo goes back to: the branch the publish started on. On a
    // rerun that is the publish branch itself, which the undo deletes, so
    // it goes back to that commit instead (as it does from a detached HEAD).
    let start = shell.output(repo, &words(&["git", "branch", "--show-current"]))?;
    let start = match start.trim() {
        "" => None,
        s if s == branch => None,
        s => Some(s.to_string()),
    };
    let back = match start {
        Some(start) => format!("git checkout {start}"),
        None => {
            let head = shell.output(repo, &words(&["git", "rev-parse", "HEAD"]))?;
            format!("git checkout --detach {}", head.trim())
        }
    };
    // One command per line: cmd.exe does not split commands on ';'.
    let undo = [
        "git reset --hard".to_string(),
        format!("git clean -fd plugins/{}", packed.name),
        back,
        format!("git branch -D {branch}"),
    ]
    .map(|c| format!("\n  {c}"))
    .concat();
    // Until the commit is made, plugins/<name> is changed but not
    // committed, and a rerun stops at the clean check: undo first.
    let uncommitted = |e: String| {
        format!(
            "{e}\nthe checkout {} is left on {branch} with plugins/{} changed. \
             Fix the cause, undo there with:{undo}\nthen run publish again",
            repo.display(),
            packed.name
        )
    };
    // After it, the checkout is clean and a rerun starts over.
    let committed = |e: String| {
        format!(
            "{e}\nthe checkout {} is left on {branch}. Fix the cause and run publish again, \
             or undo there with:{undo}",
            repo.display()
        )
    };
    for step in &before {
        if step[..2] == ["git", "rm"] {
            shell.run(repo, step).map_err(uncommitted)?;
        } else {
            shell.run(repo, step)?;
        }
    }
    place(packed, repo).map_err(uncommitted)?;
    let mut login = || shell.output(repo, &login_step());
    let registered = register(&packed.name, repo, &mut login).map_err(uncommitted)?;
    if !registered.is_empty() {
        let mut add = words(&["git", "add", "--"]);
        add.extend(registered);
        shell.run(repo, &add).map_err(uncommitted)?;
    }
    let Some((create, after)) = after.split_last() else {
        return Ok(None);
    };
    for step in after {
        if step[..2] == ["git", "push"] {
            shell.run(repo, step).map_err(committed)?;
        } else {
            shell.run(repo, step).map_err(uncommitted)?;
        }
    }
    let open = (shell.output(repo, &pr_step(packed, fork))).map_err(committed)?;
    if let Some(url) = open.lines().map(str::trim).find(|l| !l.is_empty()) {
        return Ok(Some(url.to_string()));
    }
    shell.run(repo, create).map_err(committed)?;
    Ok(None)
}

/// Writes `bytes` to `path`, making its folder.
fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("cannot make {}: {e}", parent.display()))?;
    }
    fs::write(path, bytes).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

#[cfg(test)]
mod tests;
