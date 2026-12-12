//! `h7 profile`: the shareable files of a home as a git repository.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use h7_protocol::paths::{PROFILE_DIR, SHAREABLE};

use crate::fsutil::{remove_tree, unique_suffix, write_atomic};
use crate::git::{Git, GitError};
use crate::layout::Layout;
use crate::starter::write_starter_config;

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
    };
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
}
