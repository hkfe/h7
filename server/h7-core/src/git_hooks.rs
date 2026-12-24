//! H7's git hooks, `<home>/git-hooks/`: one wrapper under every hook name.
//!
//! A thread's git runs them through `core.hooksPath`, which core puts in
//! the thread's environment (see `crate::env::coauthor`). Each runs the
//! repository's own hook of the same name, so husky, lefthook and
//! pre-commit keep working, and `prepare-commit-msg` then adds H7's
//! co-author trailer. `git commit --no-verify` skips `pre-commit` and
//! `commit-msg`, not `prepare-commit-msg`: the trailer survives it.
//!
//! In a thread, `git rev-parse --git-path hooks` names this folder, so a
//! hook installer run there (`git lfs install`, lefthook, simple-git-hooks)
//! would write into it, for every thread in every repository. The wrappers
//! are read-only, so such an installer fails instead, and new threads use
//! the folder only while every wrapper is as shipped ([`intact`]). The
//! folder stays writable, so `rm -rf` of an H7 home still works: an
//! installer may still rename a wrapper aside, and a thread already
//! running keeps the folder until it ends.

use std::fs;
use std::io;
use std::path::Path;

use crate::env::GIT_HOOKS;

/// The wrapper, the same under every name: it reads its name from `$0`.
const HOOK: &str = include_str!("../assets/git-hooks/hook.sh");

/// The hooks git runs from `core.hooksPath` (githooks(5)), except
/// [`ABSENT`].
pub const NAMES: &[&str] = &[
    "applypatch-msg",
    "pre-applypatch",
    "post-applypatch",
    "pre-commit",
    "pre-merge-commit",
    "prepare-commit-msg",
    "commit-msg",
    "post-commit",
    "pre-rebase",
    "post-checkout",
    "post-merge",
    "pre-push",
    "pre-receive",
    "update",
    "proc-receive",
    "post-receive",
    "post-update",
    "pre-auto-gc",
    "post-rewrite",
    "sendemail-validate",
    "fsmonitor-watchman",
    "p4-changelist",
    "p4-prepare-changelist",
    "p4-post-changelist",
    "p4-pre-submit",
];

/// Hooks with no wrapper, so a repository's own hook of these names does
/// not run in a thread. `push-to-checkout`: git does something else when
/// it exists, and a wrapper without a repository hook would stop a push
/// from updating the checked-out branch. `reference-transaction` and
/// `post-index-change`: git runs them on every ref update and index
/// write, and starting the wrapper each time makes everyday git in a
/// thread several times slower (on Windows a commit went from about 0.1 s
/// to 1.3 s).
pub const ABSENT: &[&str] = &[
    "push-to-checkout",
    "reference-transaction",
    "post-index-change",
];

/// The wrapper as written: Git for Windows's sh does not take CRLF,
/// whatever a checkout did.
fn text() -> String {
    HOOK.replace("\r\n", "\n")
}

/// Writes the read-only wrappers into `home`'s `git-hooks`, putting back
/// any that changed, leaving those already right alone and removing any
/// under an [`ABSENT`] name. Core points a thread's git at them only once
/// they are all there.
pub fn install(home: &Path) -> io::Result<()> {
    let dir = home.join(GIT_HOOKS);
    fs::create_dir_all(&dir)?;
    for name in ABSENT {
        let path = dir.join(name);
        if fs::symlink_metadata(&path).is_ok() {
            let _ = writable(&path);
            fs::remove_file(&path)?;
        }
    }
    let text = text();
    // prepare-commit-msg last: until it is there, nothing uses the folder.
    let names = NAMES.iter().filter(|n| **n != "prepare-commit-msg");
    for name in names.chain(["prepare-commit-msg"].iter()) {
        let path = dir.join(name);
        if fs::read(&path).ok().as_deref() != Some(text.as_bytes()) {
            // Windows replaces no read-only file.
            let _ = writable(&path);
            // Not a `home.write` (see `testkit::fault`): the wrappers are
            // H7's own files, and the disk-full tests count the home's
            // writes from the first one, types/h7.d.luau. Not synced
            // either: this runs before the server listens, and a sync per
            // wrapper made a home's first start several times slower. One
            // a crash left short is put back at the next start, and until
            // then `intact` keeps threads off the folder.
            crate::atomic::write_unsynced_keeping_mode(&path, text.as_bytes())?;
        }
        read_only(&path)?;
    }
    Ok(())
}

/// Whether every wrapper in `hooks` is there and as shipped, and nothing
/// is under an [`ABSENT`] name. Without a wrapper, git would skip the
/// repository's own hook of that name; a changed one (an installer that
/// moved it aside) may run anything.
pub fn intact(hooks: &Path) -> bool {
    let text = text();
    NAMES
        .iter()
        .all(|name| fs::read(hooks.join(name)).ok().as_deref() == Some(text.as_bytes()))
        && ABSENT
            .iter()
            .all(|name| fs::symlink_metadata(hooks.join(name)).is_err())
}

/// Executable by all, writable by none.
#[cfg(unix)]
fn read_only(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(path)?.permissions().mode();
    if mode & 0o777 != 0o555 {
        fs::set_permissions(path, fs::Permissions::from_mode(0o555))?;
    }
    Ok(())
}

/// Git for Windows runs a hook that starts with `#!`.
#[cfg(not(unix))]
fn read_only(path: &Path) -> io::Result<()> {
    let mut perms = fs::metadata(path)?.permissions();
    if !perms.readonly() {
        perms.set_readonly(true);
        fs::set_permissions(path, perms)?;
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) fn writable(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
#[allow(clippy::permissions_set_readonly_false)] // only a file of ours
pub(crate) fn writable(path: &Path) -> io::Result<()> {
    let mut perms = fs::metadata(path)?.permissions();
    perms.set_readonly(false);
    fs::set_permissions(path, perms)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::process::{Command, Output};

    use crate::env::{COAUTHOR_TRAILER, Changes};

    use super::*;

    /// A temp H7 home with the hooks, and a repository with one commit.
    struct World {
        _dir: tempfile::TempDir,
        home: PathBuf,
        repo: PathBuf,
        /// An empty global git config: the user's never counts.
        global: PathBuf,
    }

    impl World {
        fn new() -> World {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().join("home");
            let repo = dir.path().join("repo");
            let global = dir.path().join("gitconfig");
            fs::create_dir_all(&repo).unwrap();
            fs::write(&global, "").unwrap();
            install(&home).unwrap();
            let world = World {
                _dir: dir,
                home,
                repo,
                global,
            };
            world.git(None, &["init", "-q", "-b", "main"]);
            world.commit(None, &["--allow-empty", "-m", "first"]);
            world
        }

        /// A thread's environment: coauthoring with `trailer`.
        fn thread(&self, trailer: &str) -> Changes {
            let mut env = Changes::new();
            let hooks = self.home.join(GIT_HOOKS);
            crate::env::coauthor(&mut env, &hooks, trailer, &|_| None);
            env
        }

        /// Git in the repository, with `env` (a plain shell's without).
        fn git(&self, env: Option<&Changes>, args: &[&str]) -> Output {
            let out = self.run(env, args);
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            out
        }

        /// [`World::git`], which may fail.
        fn run(&self, env: Option<&Changes>, args: &[&str]) -> Output {
            let mut cmd = Command::new("git");
            cmd.args(args).current_dir(&self.repo);
            for name in [
                "GIT_CONFIG_COUNT",
                "GIT_DIR",
                "GIT_INDEX_FILE",
                "GIT_WORK_TREE",
            ] {
                cmd.env_remove(name);
            }
            cmd.env("GIT_CONFIG_GLOBAL", &self.global)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@example.com")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@example.com")
                .env_remove("H7_COAUTHOR")
                .env_remove(crate::env::TRAILER_VAR);
            for (k, v) in env.into_iter().flatten() {
                match v {
                    Some(v) => cmd.env(k, v),
                    None => cmd.env_remove(k),
                };
            }
            cmd.output().unwrap()
        }

        fn commit(&self, env: Option<&Changes>, args: &[&str]) {
            let mut all = vec!["commit", "-q"];
            all.extend(args);
            self.git(env, &all);
        }

        /// The last commit's message.
        fn message(&self) -> String {
            let out = self.git(None, &["log", "-1", "--format=%B"]);
            String::from_utf8(out.stdout).unwrap()
        }

        /// A hook of the repository's in `dir` (from the repository) that
        /// leaves a file named after it.
        fn repo_hook(&self, dir: &str, name: &str) {
            let dir = self.repo.join(dir);
            fs::create_dir_all(&dir).unwrap();
            let path = dir.join(name);
            fs::write(&path, format!("#!/bin/sh\necho \"$@\" > ran-{name}\n")).unwrap();
            executable(&path).unwrap();
        }

        fn ran(&self, name: &str) -> bool {
            self.repo.join(format!("ran-{name}")).is_file()
        }
    }

    fn count(text: &str, part: &str) -> usize {
        text.matches(part).count()
    }

    /// A repository's hook, runnable.
    fn executable(path: &Path) -> io::Result<()> {
        writable(path)
    }

    #[test]
    fn a_hook_installer_in_a_thread_cannot_change_h7s_hooks() {
        let world = World::new();
        let env = world.thread(COAUTHOR_TRAILER);
        // What git lfs install and lefthook ask git for.
        let out = world.git(Some(&env), &["rev-parse", "--git-path", "hooks"]);
        let hooks = PathBuf::from(String::from_utf8(out.stdout).unwrap().trim());
        let ours = world.home.join(GIT_HOOKS);
        assert_eq!(
            fs::canonicalize(&hooks).unwrap(),
            fs::canonicalize(&ours).unwrap()
        );
        for name in ["pre-push", "pre-commit", "prepare-commit-msg"] {
            assert!(
                fs::write(hooks.join(name), "#!/bin/sh\n").is_err(),
                "{name}"
            );
        }
        assert!(intact(&ours));
    }

    #[test]
    fn a_changed_hook_is_not_used_until_the_server_writes_it_again() {
        let world = World::new();
        let hooks = world.home.join(GIT_HOOKS);
        assert!(intact(&hooks));
        // An installer that moves H7's hook aside and writes its own.
        let path = hooks.join("pre-commit");
        writable(&path).unwrap();
        fs::rename(&path, hooks.join("pre-commit.old")).unwrap();
        assert!(!intact(&hooks));
        fs::write(&path, "#!/bin/sh\n").unwrap();
        assert!(!intact(&hooks));
        install(&world.home).unwrap();
        assert!(intact(&hooks));
        assert!(fs::write(&path, "#!/bin/sh\n").is_err());
        // One under a name H7 leaves out also stops it, until removed.
        fs::write(hooks.join("reference-transaction"), "#!/bin/sh\n").unwrap();
        assert!(!intact(&hooks));
        install(&world.home).unwrap();
        assert!(intact(&hooks));
    }

    // Git runs these on every ref update and index write: a wrapper there
    // makes every commit in a thread much slower.
    #[test]
    fn no_hook_for_every_ref_update_or_index_write() {
        let world = World::new();
        let hooks = world.home.join(GIT_HOOKS);
        for name in ABSENT {
            assert!(!NAMES.contains(name), "{name}");
            assert!(!hooks.join(name).exists(), "{name}");
        }
    }

    // Git for Windows also runs a hook named <hook>.exe; so does the
    // wrapper, since Git for Windows's sh finds it as <hook>.
    #[cfg(windows)]
    #[test]
    fn a_repositorys_exe_hook_still_runs_on_windows() {
        let world = World::new();
        // git with no arguments fails: the commit stops only if it ran.
        let out = world.git(None, &["--exec-path"]);
        let exec = PathBuf::from(String::from_utf8(out.stdout).unwrap().trim());
        let hook = world.repo.join(".git").join("hooks").join("pre-commit.exe");
        fs::copy(exec.join("git.exe"), &hook).unwrap();
        let args = ["commit", "-q", "--allow-empty", "-m", "change"];
        assert!(!world.run(None, &args).status.success());
        let env = world.thread(COAUTHOR_TRAILER);
        assert!(!world.run(Some(&env), &args).status.success());
        assert_eq!(world.message().trim(), "first");
    }

    // The wrappers are written before the server listens: a sync each
    // made a home's first start 6 to 8 times slower (perf-1).
    #[test]
    fn installing_the_hooks_syncs_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let before = crate::atomic::syncs();
        install(&home).unwrap();
        assert_eq!(crate::atomic::syncs(), before);
        assert!(intact(&home.join(GIT_HOOKS)));
        // One a crash left short is written again, still with no sync.
        let path = home.join(GIT_HOOKS).join("pre-commit");
        writable(&path).unwrap();
        fs::write(&path, "").unwrap();
        assert!(!intact(&home.join(GIT_HOOKS)));
        install(&home).unwrap();
        assert_eq!(crate::atomic::syncs(), before);
        assert!(intact(&home.join(GIT_HOOKS)));
    }

    #[test]
    fn every_hook_is_written_with_unix_line_ends() {
        let world = World::new();
        for name in NAMES {
            let text = fs::read_to_string(world.home.join(GIT_HOOKS).join(name)).unwrap();
            assert!(text.starts_with("#!/bin/sh\n"), "{name}");
            assert!(!text.contains('\r'), "{name}");
        }
        // Again: nothing to do.
        install(&world.home).unwrap();
        assert!(intact(&world.home.join(GIT_HOOKS)));
    }

    #[test]
    fn a_threads_commit_gets_the_trailer_once() {
        let world = World::new();
        let env = world.thread(COAUTHOR_TRAILER);
        world.commit(Some(&env), &["--allow-empty", "-m", "change"]);
        let message = world.message();
        assert_eq!(count(&message, COAUTHOR_TRAILER), 1, "{message}");
        assert!(message.starts_with("change\n"), "{message}");
    }

    #[test]
    fn a_message_starting_with_a_hash_still_gets_the_trailer() {
        let world = World::new();
        let env = world.thread(COAUTHOR_TRAILER);
        world.commit(Some(&env), &["--allow-empty", "-m", "#1 x"]);
        let message = world.message();
        assert_eq!(count(&message, COAUTHOR_TRAILER), 1, "{message}");
        assert!(message.starts_with("#1 x\n"), "{message}");
    }

    #[test]
    fn a_dashes_line_in_the_body_still_gets_a_real_trailer() {
        let world = World::new();
        let env = world.thread(COAUTHOR_TRAILER);
        world.commit(
            Some(&env),
            &["--allow-empty", "-m", "Summary.\n\n---\n\nTest plan: x"],
        );
        let message = world.message();
        assert_eq!(count(&message, COAUTHOR_TRAILER), 1, "{message}");
        let out = world.git(None, &["log", "-1", "--format=%(trailers)"]);
        let trailers = String::from_utf8(out.stdout).unwrap();
        assert!(trailers.contains(COAUTHOR_TRAILER), "{message:?}");
    }

    #[test]
    fn the_repositorys_own_hooks_still_run() {
        let world = World::new();
        // Husky's way: core.hooksPath in the repository's config.
        world.git(None, &["config", "core.hooksPath", ".husky"]);
        world.repo_hook(".husky", "pre-commit");
        world.repo_hook(".husky", "commit-msg");
        world.repo_hook(".husky", "prepare-commit-msg");
        let env = world.thread(COAUTHOR_TRAILER);
        world.commit(Some(&env), &["--allow-empty", "-m", "change"]);
        assert!(world.ran("pre-commit"));
        assert!(world.ran("commit-msg"));
        // With git's arguments.
        let args = fs::read_to_string(world.repo.join("ran-prepare-commit-msg")).unwrap();
        assert!(args.contains("COMMIT_EDITMSG message"), "{args}");
        assert_eq!(count(&world.message(), COAUTHOR_TRAILER), 1);
    }

    #[test]
    fn hooks_in_the_git_folder_still_run() {
        let world = World::new();
        world.repo_hook(".git/hooks", "pre-commit");
        world.repo_hook(".git/hooks", "post-commit");
        let env = world.thread(COAUTHOR_TRAILER);
        world.commit(Some(&env), &["--allow-empty", "-m", "change"]);
        assert!(world.ran("pre-commit"));
        assert!(world.ran("post-commit"));
    }

    #[test]
    fn a_failing_repository_hook_still_stops_the_commit() {
        let world = World::new();
        let path = world.repo.join(".git").join("hooks").join("pre-commit");
        fs::write(&path, "#!/bin/sh\nexit 1\n").unwrap();
        executable(&path).unwrap();
        let env = world.thread(COAUTHOR_TRAILER);
        let out = world.run(
            Some(&env),
            &["commit", "-q", "--allow-empty", "-m", "change"],
        );
        assert!(!out.status.success());
        assert_eq!(world.message().trim(), "first");
    }

    #[test]
    fn no_verify_keeps_the_trailer() {
        let world = World::new();
        world.repo_hook(".git/hooks", "pre-commit");
        let env = world.thread(COAUTHOR_TRAILER);
        world.commit(
            Some(&env),
            &["--no-verify", "--allow-empty", "-m", "change"],
        );
        assert!(!world.ran("pre-commit"));
        assert_eq!(count(&world.message(), COAUTHOR_TRAILER), 1);
    }

    #[test]
    fn amending_does_not_add_it_twice() {
        let world = World::new();
        let env = world.thread(COAUTHOR_TRAILER);
        world.commit(Some(&env), &["--allow-empty", "-m", "change"]);
        world.commit(Some(&env), &["--allow-empty", "--amend", "--no-edit"]);
        world.commit(Some(&env), &["--allow-empty", "--amend", "-m", "again"]);
        let message = world.message();
        assert_eq!(count(&message, COAUTHOR_TRAILER), 1, "{message}");
    }

    #[test]
    fn fixups_and_merges_get_none() {
        let world = World::new();
        let env = world.thread(COAUTHOR_TRAILER);
        world.commit(Some(&env), &["--allow-empty", "-m", "fixup! first"]);
        assert_eq!(count(&world.message(), COAUTHOR_TRAILER), 0);
        world.git(None, &["checkout", "-q", "-b", "side"]);
        world.commit(None, &["--allow-empty", "-m", "side"]);
        world.git(None, &["checkout", "-q", "main"]);
        world.commit(None, &["--allow-empty", "-m", "main"]);
        world.git(Some(&env), &["merge", "-q", "--no-ff", "--no-edit", "side"]);
        assert_eq!(count(&world.message(), COAUTHOR_TRAILER), 0);
    }

    #[test]
    fn a_conflicted_merge_finished_with_commit_m_gets_none() {
        let world = World::new();
        let env = world.thread(COAUTHOR_TRAILER);
        let file = world.repo.join("f");
        world.git(None, &["checkout", "-q", "-b", "side"]);
        fs::write(&file, "side\n").unwrap();
        world.git(None, &["add", "f"]);
        world.commit(None, &["-m", "side"]);
        world.git(None, &["checkout", "-q", "main"]);
        fs::write(&file, "main\n").unwrap();
        world.git(None, &["add", "f"]);
        world.commit(None, &["-m", "main"]);
        assert!(!world.run(None, &["merge", "-q", "side"]).status.success());
        fs::write(&file, "both\n").unwrap();
        world.git(None, &["add", "f"]);
        world.commit(Some(&env), &["-m", "merged"]);
        let parents = world.git(None, &["log", "-1", "--format=%P"]);
        assert_eq!(
            String::from_utf8_lossy(&parents.stdout)
                .split_whitespace()
                .count(),
            2
        );
        assert_eq!(count(&world.message(), COAUTHOR_TRAILER), 0);
    }

    #[test]
    fn an_unedited_verbose_commit_still_aborts() {
        let world = World::new();
        let mut env = world.thread(COAUTHOR_TRAILER);
        env.insert("GIT_EDITOR".into(), Some("true".into()));
        fs::write(world.repo.join("f"), "new\n").unwrap();
        world.git(None, &["add", "f"]);
        let out = world.run(Some(&env), &["commit", "-q", "-v"]);
        assert!(!out.status.success());
        assert_eq!(world.message().trim(), "first");
    }

    #[test]
    fn turned_off_or_from_a_plain_shell_there_is_none() {
        let world = World::new();
        // Coauthoring off: core adds no hooks path at all.
        world.commit(Some(&Changes::new()), &["--allow-empty", "-m", "off"]);
        assert_eq!(count(&world.message(), COAUTHOR_TRAILER), 0);
        // A plain shell.
        world.commit(None, &["--allow-empty", "-m", "plain"]);
        assert_eq!(count(&world.message(), COAUTHOR_TRAILER), 0);
        // H7_COAUTHOR=0 in the thread's shell.
        let mut env = world.thread(COAUTHOR_TRAILER);
        env.insert("H7_COAUTHOR".into(), Some("0".into()));
        world.commit(Some(&env), &["--allow-empty", "-m", "zero"]);
        assert_eq!(count(&world.message(), COAUTHOR_TRAILER), 0);
    }

    #[test]
    fn the_trailer_text_is_the_setting() {
        let world = World::new();
        let env = world.thread("Helped-by: someone <s@example.com>");
        world.commit(Some(&env), &["--allow-empty", "-m", "change"]);
        let message = world.message();
        assert!(
            message.ends_with("\n\nHelped-by: someone <s@example.com>\n\n")
                || message.ends_with("\n\nHelped-by: someone <s@example.com>\n"),
            "{message:?}"
        );
    }
}
