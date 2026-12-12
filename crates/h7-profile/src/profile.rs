//! `h7 profile`: the shareable files of a home as a git repository.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use h7_protocol::paths::{PROFILE_DIR, SHAREABLE};
use h7_protocol::plugin::is_plugin_name;

use crate::fsutil::{remove_tree, unique_suffix, write_atomic};
use crate::git::{Git, GitError};
use crate::layout::Layout;
use crate::lock::{LockDiff, LockError, Lockfile, diff};
use crate::starter::write_starter_config;
use crate::tree::{MARKER, checksum_dir};

pub const GITIGNORE_BEGIN: &str = "# >>> h7: installed plugins, fetched again from plugins.lock";
pub const GITIGNORE_END: &str = "# <<< h7";
const GITIGNORE_HEAD: &str = "\
# Written by h7. Machine-only state (sessions, logs, memory, plugin data,
# approvals in plugins.json, caches) lives outside this folder and never belongs here.
*.tmp
*.corrupt-*
plugins.json
";

#[derive(Debug, thiserror::Error)]
pub enum ProfileError {
    #[error("no profile at {}; `h7 profile init` makes one, `h7 profile clone <url>` fetches one", .0.display())]
    NoProfile(PathBuf),
    #[error("a profile already exists at {}", .0.display())]
    Exists(PathBuf),
    #[error("{} is not a git repository", .0.display())]
    NotARepo(PathBuf),
    #[error("the profile has no remote named origin; add one with `git -C {} remote add origin <url>`", .0.display())]
    NoRemote(PathBuf),
    #[error(transparent)]
    Lock(#[from] LockError),
    #[error(
        "plugins/{} installed by h7 but no longer in plugins.lock would be committed; \
         run `h7 plugin sync` first",
        .0.join(", plugins/")
    )]
    Unlisted(Vec<String>),
    #[error("{0:?} is not a git URL H7 accepts")]
    BadUrl(String),
    #[error(transparent)]
    Git(#[from] GitError),
    #[error("{}: {source}", .path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

pub(crate) fn io_error(path: &Path) -> impl FnOnce(std::io::Error) -> ProfileError + '_ {
    move |source| ProfileError::Io {
        path: path.to_owned(),
        source,
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct InitReport {
    /// Shareable files moved from the home into the profile, in `SHAREABLE` order.
    pub moved: Vec<String>,
    pub wrote_starter: bool,
}

/// Makes `<home>/profile` a git repository holding the shareable files.
/// Moves those that exist under the home into it; writes a starter
/// `config.toml` if none was moved, and the `.gitignore`; stages everything
/// (`git add -A`) without committing. A missing git fails before anything moves.
pub fn init(layout: &Layout, git: &Git) -> Result<InitReport, ProfileError> {
    let profile = layout.profile_dir();
    if profile.exists() {
        return Err(ProfileError::Exists(profile));
    }
    git.version()?;
    let home = layout.home();
    std::fs::create_dir_all(home).map_err(io_error(home))?;
    // Built beside the home's files, renamed into place once it is a repository.
    let staging = home.join(format!("{PROFILE_DIR}.init-{}", unique_suffix()));
    let made = std::fs::create_dir(&staging)
        .map_err(io_error(&staging))
        .and_then(|()| {
            git.run(
                None,
                [
                    OsStr::new("init"),
                    OsStr::new("--quiet"),
                    staging.as_os_str(),
                ],
            )?;
            git.run(Some(&staging), ["symbolic-ref", "HEAD", "refs/heads/main"])?;
            write_gitignore(&staging, &[])
        })
        .and_then(|()| std::fs::rename(&staging, &profile).map_err(io_error(&profile)));
    if let Err(error) = made {
        let _ = remove_tree(&staging);
        return Err(error);
    }

    let mut report = InitReport::default();
    for name in SHAREABLE {
        let from = home.join(name);
        if !from.exists() {
            continue;
        }
        let to = profile.join(name);
        if let Err(source) = std::fs::rename(&from, &to) {
            // Put back what already moved, then remove the half-made profile.
            for moved in &report.moved {
                let _ = std::fs::rename(profile.join(moved), home.join(moved));
            }
            let _ = remove_tree(&profile);
            return Err(ProfileError::Io { path: from, source });
        }
        report.moved.push(name.to_owned());
    }
    let config = profile.join("config.toml");
    report.wrote_starter = write_starter_config(&config).map_err(io_error(&config))?;
    git.run(Some(&profile), ["add", "-A"])?;
    Ok(report)
}

/// Writes the profile's `.gitignore`: the lines already there (or the fixed
/// head for a new file), then the managed block listing `installed` plugin
/// folders. Lines outside the block are the user's and are kept.
pub fn write_gitignore(profile: &Path, installed: &[&str]) -> Result<(), ProfileError> {
    let path = profile.join(".gitignore");
    let current = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => GITIGNORE_HEAD.to_owned(),
        Err(source) => return Err(ProfileError::Io { path, source }),
    };
    let text = with_block(&current, installed);
    write_atomic(&path, text.as_bytes()).map_err(io_error(&path))
}

pub(crate) fn with_block(current: &str, installed: &[&str]) -> String {
    let mut kept = Vec::new();
    let mut inside = false;
    for line in current.lines() {
        if line == GITIGNORE_BEGIN {
            inside = true;
        } else if inside {
            inside = line != GITIGNORE_END;
        } else {
            kept.push(line);
        }
    }
    while kept.last().is_some_and(|line| line.is_empty()) {
        kept.pop();
    }
    let mut text = kept.join("\n");
    if !text.is_empty() {
        text.push_str("\n\n");
    }
    text.push_str(GITIGNORE_BEGIN);
    text.push('\n');
    for name in installed {
        text.push_str(&format!("/plugins/{name}/\n"));
    }
    text.push_str(GITIGNORE_END);
    text.push('\n');
    text
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileStatus {
    pub dir: PathBuf,
    /// `<home>/profile` is a directory: H7 reads the shareable files from it.
    pub in_use: bool,
    /// It has a `.git`.
    pub repo: bool,
    pub branch: Option<String>,
    /// The URL of `origin`.
    pub remote: Option<String>,
    /// `git status --porcelain` lines.
    pub changes: Vec<String>,
    /// Commits only here, commits only upstream; `None` without an upstream.
    pub ahead_behind: Option<(u32, u32)>,
    pub ignored_legacy: Vec<PathBuf>,
    /// Plugin folders and lock entries, compared.
    pub plugins: Vec<PluginStatus>,
}

pub fn status(layout: &Layout, git: &Git) -> Result<ProfileStatus, ProfileError> {
    let dir = layout.profile_dir();
    let mut status = ProfileStatus {
        dir: dir.clone(),
        in_use: layout.profile_in_use(),
        repo: false,
        branch: None,
        remote: None,
        changes: Vec::new(),
        ahead_behind: None,
        ignored_legacy: layout.ignored_legacy(),
        plugins: Vec::new(),
    };
    if status.in_use {
        status.plugins = plugin_status(layout)?;
    }
    // `.git` itself, not `rev-parse`: a home inside another repository must
    // not count as a profile repository.
    if !status.in_use || !dir.join(".git").exists() {
        return Ok(status);
    }
    status.repo = true;
    status.branch = git
        .run_text(Some(&dir), ["symbolic-ref", "--short", "-q", "HEAD"])
        .ok()
        .filter(|branch| !branch.is_empty());
    status.remote = git
        .run_text(Some(&dir), ["remote", "get-url", "origin"])
        .ok();
    let porcelain = git.run_text(Some(&dir), ["status", "--porcelain"])?;
    status.changes = porcelain.lines().map(str::to_owned).collect();
    if let Ok(counts) = git.run_text(
        Some(&dir),
        ["rev-list", "--left-right", "--count", "HEAD...@{upstream}"],
    ) {
        let mut numbers = counts.split_whitespace().map(str::parse::<u32>);
        if let (Some(Ok(ahead)), Some(Ok(behind))) = (numbers.next(), numbers.next()) {
            status.ahead_behind = Some((ahead, behind));
        }
    }
    Ok(status)
}

pub const DEFAULT_PUSH_MESSAGE: &str = "Update H7 profile";

/// A URL git must not read as an option or a command.
pub(crate) fn url_ok(url: &str) -> bool {
    !url.trim().is_empty() && !url.starts_with('-') && !url.chars().any(char::is_control)
}

/// The profile folder, checked to be a git repository.
pub(crate) fn repo_dir(layout: &Layout) -> Result<PathBuf, ProfileError> {
    let dir = layout.profile_dir();
    if !dir.is_dir() {
        return Err(ProfileError::NoProfile(dir));
    }
    if !dir.join(".git").exists() {
        return Err(ProfileError::NotARepo(dir));
    }
    Ok(dir)
}

#[derive(Debug, PartialEq, Eq)]
pub struct CloneReport {
    pub dir: PathBuf,
    /// It holds at least one shareable file; otherwise the URL may be the wrong repository.
    pub looks_like_profile: bool,
    pub ignored_legacy: Vec<PathBuf>,
}

/// Clones `url` into `<home>/profile`. The clone is made beside it and
/// renamed into place, so a failed clone leaves nothing behind.
pub fn clone(layout: &Layout, git: &Git, url: &str) -> Result<CloneReport, ProfileError> {
    if !url_ok(url) {
        return Err(ProfileError::BadUrl(url.to_owned()));
    }
    let profile = layout.profile_dir();
    if profile.exists() {
        return Err(ProfileError::Exists(profile));
    }
    git.version()?;
    let home = layout.home();
    std::fs::create_dir_all(home).map_err(io_error(home))?;
    let staging = home.join(format!("{PROFILE_DIR}.clone-{}", unique_suffix()));
    let cloned = git.run_visible(
        None,
        [
            OsStr::new("clone"),
            OsStr::new("--quiet"),
            OsStr::new("--"),
            OsStr::new(url),
            staging.as_os_str(),
        ],
    );
    if let Err(error) = cloned {
        let _ = remove_tree(&staging);
        return Err(error.into());
    }
    if let Err(source) = std::fs::rename(&staging, &profile) {
        let _ = remove_tree(&staging);
        return Err(ProfileError::Io {
            path: profile,
            source,
        });
    }
    Ok(CloneReport {
        looks_like_profile: SHAREABLE.iter().any(|name| profile.join(name).exists()),
        dir: profile,
        ignored_legacy: layout.ignored_legacy(),
    })
}

#[derive(Debug, PartialEq, Eq)]
pub struct PullReport {
    pub lock: LockDiff,
}

/// `git pull --ff-only`. Reports what changed in `plugins.lock`; installs nothing.
pub fn pull(layout: &Layout, git: &Git) -> Result<PullReport, ProfileError> {
    let dir = repo_dir(layout)?;
    let lock = dir.join("plugins.lock");
    let before = Lockfile::load(&lock)?;
    git.run_visible(Some(&dir), ["pull", "--quiet", "--ff-only"])?;
    let after = Lockfile::load(&lock)?;
    Ok(PullReport {
        lock: diff(&before, &after),
    })
}

#[derive(Debug, PartialEq, Eq)]
pub struct PushReport {
    pub committed: bool,
}

/// Commits every change in the profile (`git add -A`) and pushes to origin.
pub fn push(layout: &Layout, git: &Git, message: Option<&str>) -> Result<PushReport, ProfileError> {
    let dir = repo_dir(layout)?;
    if git
        .run(Some(&dir), ["remote", "get-url", "origin"])
        .is_err()
    {
        return Err(ProfileError::NoRemote(dir));
    }
    let unlisted: Vec<String> = plugin_status(layout)?
        .into_iter()
        .filter(|s| s.drift == Drift::Unlisted)
        .map(|s| s.name)
        .collect();
    if !unlisted.is_empty() {
        return Err(ProfileError::Unlisted(unlisted));
    }
    git.run(Some(&dir), ["add", "-A"])?;
    let committed = !git
        .run_text(Some(&dir), ["status", "--porcelain"])?
        .is_empty();
    if committed {
        let message = message.unwrap_or(DEFAULT_PUSH_MESSAGE);
        git.run_visible(Some(&dir), ["commit", "--quiet", "-m", message])?;
    }
    git.run_visible(Some(&dir), ["push", "--quiet", "-u", "origin", "HEAD"])?;
    Ok(PushReport { committed })
}

/// One plugin folder or lock entry, compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drift {
    /// Installed and identical to the lock.
    Ok,
    /// In the lock, no folder: `h7 plugin sync` installs it.
    Missing,
    /// In the lock, folder edited by hand.
    Modified,
    /// Installed by h7 (marker present) but not in the lock: `sync` removes it.
    Unlisted,
    /// The user's own plugin: no marker, not in the lock. Committed with the profile.
    Local,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginStatus {
    pub name: String,
    pub drift: Drift,
    /// From the lock.
    pub version: Option<String>,
}

/// Every lock entry and plugin folder, by name.
pub fn plugin_status(layout: &Layout) -> Result<Vec<PluginStatus>, ProfileError> {
    let lock = Lockfile::load(&layout.lock_file())?;
    let plugins = layout.plugins_dir();
    let mut names: std::collections::BTreeSet<String> = lock.plugins.keys().cloned().collect();
    if let Ok(entries) = std::fs::read_dir(&plugins) {
        for entry in entries.flatten() {
            if entry.path().is_dir()
                && let Ok(name) = entry.file_name().into_string()
                && is_plugin_name(&name)
            {
                names.insert(name);
            }
        }
    }
    Ok(names
        .into_iter()
        .map(|name| {
            let dir = plugins.join(&name);
            let locked = lock.plugins.get(&name);
            let drift = match (locked, dir.is_dir()) {
                (Some(_), false) => Drift::Missing,
                (Some(locked), true) => {
                    if checksum_dir(&dir).ok().as_deref() == Some(locked.sha256.as_str()) {
                        Drift::Ok
                    } else {
                        Drift::Modified
                    }
                }
                (None, _) if dir.join(MARKER).is_file() => Drift::Unlisted,
                (None, _) => Drift::Local,
            };
            PluginStatus {
                version: locked.map(|l| l.version.clone()),
                name,
                drift,
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::test_support::git;

    fn home() -> (tempfile::TempDir, Layout) {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::at(dir.path());
        (dir, layout)
    }

    #[test]
    fn init_moves_shareable_files_and_leaves_machine_state() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let h = layout.home();
        std::fs::write(h.join("config.toml"), "[plugins.a]\nx = 1\n").unwrap();
        std::fs::create_dir_all(h.join("plugins").join("a")).unwrap();
        std::fs::write(h.join("plugins").join("a").join("init.luau"), "").unwrap();
        std::fs::write(h.join("plugins.json"), "{}").unwrap();
        std::fs::create_dir_all(h.join("sessions")).unwrap();

        let report = init(&layout, &git()).unwrap();

        assert_eq!(report.moved, ["config.toml", "plugins"]);
        assert!(!report.wrote_starter);
        let p = layout.profile_dir();
        assert!(p.join(".git").is_dir());
        assert_eq!(
            std::fs::read_to_string(p.join("config.toml")).unwrap(),
            "[plugins.a]\nx = 1\n"
        );
        assert!(p.join("plugins").join("a").join("init.luau").is_file());
        assert!(!h.join("config.toml").exists());
        assert!(!h.join("plugins").exists());
        // Machine-only state stays where it was and never enters the profile.
        assert!(h.join("plugins.json").is_file());
        assert!(h.join("sessions").is_dir());
        assert!(!p.join("plugins.json").exists());
        let ignore = std::fs::read_to_string(p.join(".gitignore")).unwrap();
        assert!(ignore.lines().any(|l| l == "plugins.json"), "{ignore}");
        assert!(ignore.contains(GITIGNORE_BEGIN) && ignore.contains(GITIGNORE_END));
        // Staged, not committed.
        let s = status(&layout, &git()).unwrap();
        assert!(s.in_use && s.repo);
        assert_eq!(s.branch.as_deref(), Some("main"));
        assert!(
            s.changes
                .iter()
                .any(|l| l.starts_with("A ") && l.ends_with("config.toml"))
        );
    }

    #[test]
    fn init_writes_a_starter_config_when_there_is_none() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let report = init(&layout, &git()).unwrap();
        assert!(report.moved.is_empty());
        assert!(report.wrote_starter);
        let text = std::fs::read_to_string(layout.profile_dir().join("config.toml")).unwrap();
        assert_eq!(text, crate::starter::STARTER_CONFIG);
    }

    #[test]
    fn init_refuses_an_existing_profile() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        std::fs::create_dir_all(layout.profile_dir()).unwrap();
        assert!(matches!(
            init(&layout, &git()),
            Err(ProfileError::Exists(_))
        ));
    }

    #[test]
    fn init_without_git_changes_nothing() {
        let (_dir, layout) = home();
        std::fs::write(layout.home().join("config.toml"), "").unwrap();
        let error = init(&layout, &Git::with_program("h7-no-such-git-program")).unwrap_err();
        assert!(
            matches!(error, ProfileError::Git(GitError::Missing { .. })),
            "{error:?}"
        );
        assert!(!layout.profile_dir().exists());
        assert!(layout.home().join("config.toml").is_file());
        let leftovers: Vec<_> = std::fs::read_dir(layout.home()).unwrap().collect();
        assert_eq!(leftovers.len(), 1, "only config.toml: {leftovers:?}");
    }

    #[test]
    fn the_managed_block_is_replaced_and_user_lines_kept() {
        let current = format!(
            "{GITIGNORE_HEAD}\nmy-notes.txt\n\n{GITIGNORE_BEGIN}\n/plugins/old/\n{GITIGNORE_END}\n"
        );
        let text = with_block(&current, &["a", "b"]);
        assert!(text.contains("my-notes.txt\n"));
        assert!(!text.contains("/plugins/old/"));
        assert!(text.ends_with(&format!(
            "{GITIGNORE_BEGIN}\n/plugins/a/\n/plugins/b/\n{GITIGNORE_END}\n"
        )));
        assert_eq!(with_block(&text, &["a", "b"]), text, "idempotent");
    }

    #[test]
    fn status_without_a_profile_and_with_ignored_legacy_files() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let s = status(&layout, &git()).unwrap();
        assert!(!s.in_use && !s.repo && s.ignored_legacy.is_empty());
        init(&layout, &git()).unwrap();
        std::fs::create_dir(layout.home().join("plugins")).unwrap();
        let s = status(&layout, &git()).unwrap();
        assert_eq!(s.ignored_legacy, vec![layout.home().join("plugins")]);
        assert_eq!(s.remote, None);
        assert_eq!(s.ahead_behind, None);
    }

    use crate::test_support::{bare_repo, file_url};

    /// A home with an initialised profile whose origin is a fresh bare repo.
    fn home_with_remote() -> (tempfile::TempDir, Layout, tempfile::TempDir, String) {
        let (dir, layout) = home();
        init(&layout, &git()).unwrap();
        let (remote_dir, bare) = bare_repo();
        let url = file_url(&bare);
        git()
            .run(
                Some(&layout.profile_dir()),
                ["remote", "add", "origin", url.as_str()],
            )
            .unwrap();
        (dir, layout, remote_dir, url)
    }

    #[test]
    fn push_then_clone_on_another_home_then_pull() {
        crate::skip_without_git!();
        let (_a, a, _remote, url) = home_with_remote();
        std::fs::write(a.profile_dir().join("config.toml"), "[plugins.x]\nv = 1\n").unwrap();
        assert!(push(&a, &git(), None).unwrap().committed);
        assert!(!push(&a, &git(), None).unwrap().committed, "nothing new");

        let (_b, b) = home();
        let cloned = clone(&b, &git(), &url).unwrap();
        assert!(cloned.looks_like_profile);
        assert_eq!(
            std::fs::read_to_string(b.profile_dir().join("config.toml")).unwrap(),
            "[plugins.x]\nv = 1\n"
        );
        assert!(!b.profile_dir().join("plugins.json").exists());
        let s = status(&b, &git()).unwrap();
        assert_eq!(s.ahead_behind, Some((0, 0)));
        assert_eq!(s.remote.as_deref(), Some(url.as_str()));

        std::fs::write(a.profile_dir().join("plugins.lock"), "format = 1\n").unwrap();
        push(&a, &git(), Some("lock")).unwrap();
        assert!(
            pull(&b, &git()).unwrap().lock.is_empty(),
            "an empty lock adds nothing"
        );
        assert!(b.profile_dir().join("plugins.lock").is_file());
    }

    #[test]
    fn clone_refuses_an_existing_profile_and_a_failed_clone_leaves_nothing() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let missing = file_url(&layout.home().join("no-such.git"));
        assert!(clone(&layout, &git(), &missing).is_err());
        assert!(!layout.profile_dir().exists());
        let names: Vec<_> = std::fs::read_dir(layout.home()).unwrap().collect();
        assert!(names.is_empty(), "no staging folder left: {names:?}");

        init(&layout, &git()).unwrap();
        assert!(matches!(
            clone(&layout, &git(), &missing),
            Err(ProfileError::Exists(_))
        ));
    }

    #[test]
    fn clone_refuses_an_option_disguised_as_a_url() {
        let (_dir, layout) = home();
        assert!(matches!(
            clone(&layout, &git(), "--upload-pack=evil"),
            Err(ProfileError::BadUrl(_))
        ));
    }

    #[test]
    fn push_needs_a_profile_repository_and_a_remote() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        assert!(matches!(
            push(&layout, &git(), None),
            Err(ProfileError::NoProfile(_))
        ));
        std::fs::create_dir(layout.profile_dir()).unwrap();
        assert!(matches!(
            push(&layout, &git(), None),
            Err(ProfileError::NotARepo(_))
        ));
        std::fs::remove_dir(layout.profile_dir()).unwrap();
        init(&layout, &git()).unwrap();
        assert!(matches!(
            push(&layout, &git(), None),
            Err(ProfileError::NoRemote(_))
        ));
    }

    #[test]
    fn push_refuses_while_an_unlisted_installed_plugin_would_be_committed() {
        crate::skip_without_git!();
        let (_a, a, _remote, _url) = home_with_remote();
        let dir = a.plugins_dir().join("gone");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("init.luau"), "").unwrap();
        std::fs::write(dir.join(crate::tree::MARKER), "x\n").unwrap();
        let error = push(&a, &git(), None).unwrap_err();
        assert!(
            matches!(error, ProfileError::Unlisted(ref names) if names == &["gone"]),
            "{error:?}"
        );
    }

    #[test]
    fn pull_reports_lock_changes_by_name() {
        crate::skip_without_git!();
        let (_a, a, _remote, url) = home_with_remote();
        push(&a, &git(), None).unwrap();
        let (_b, b) = home();
        clone(&b, &git(), &url).unwrap();
        std::fs::write(
            a.profile_dir().join("plugins.lock"),
            format!(
                "format = 1\n[plugins.hello]\nversion = \"1.0.0\"\nregistry = \"r\"\nsource = \"file:///x\"\ncommit = \"{}\"\nsha256 = \"{}\"\n",
                "1".repeat(40),
                "2".repeat(64)
            ),
        )
        .unwrap();
        push(&a, &git(), None).unwrap();
        let report = pull(&b, &git()).unwrap();
        assert_eq!(report.lock.added, ["hello"]);
        assert!(pull(&b, &git()).unwrap().lock.is_empty());
    }
}
