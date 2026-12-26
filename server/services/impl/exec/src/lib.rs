//! The exec service: runs a program the grant names, found on the
//! server's `PATH` by its bare name and started directly (never through a
//! shell), in a folder the Warden resolved, with a cleared environment, a
//! time limit, capped output, and no console window or prompt.
//!
//! A program the grant names is trusted with what it can do. The service
//! refuses the variables that would make the child load other code than
//! the program (`PATH`, the loader's, the interpreters' startup hooks,
//! git's), but a program's own arguments can still make it run other code
//! (git's `-c core.sshCommand=...`, a cargo build script). That is why
//! `run` is I0 only.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

pub mod spawn;

/// The most of stdout and of stderr kept; the rest is read and dropped.
pub const MAX_OUTPUT: usize = 4 * 1024 * 1024;
/// A run's time limit when it gives none, and the most it may give.
pub const DEFAULT_TIMEOUT_MS: u32 = 60_000;
pub const MAX_TIMEOUT_MS: u32 = 600_000;

/// Variables the caller may not set, compared without case: they would
/// make the program (or what it starts) load other code.
const REFUSED_ENV: &[&str] = &[
    "PATH",
    "PATHEXT",
    "IFS",
    "BASH_ENV",
    "ENV",
    "NODE_OPTIONS",
    "PYTHONPATH",
    "PYTHONSTARTUP",
    "PERL5OPT",
    "RUBYOPT",
];
/// Prefixes of refused variables: the loader's and git's.
const REFUSED_PREFIXES: &[&str] = &["LD_", "DYLD_", "GIT_"];

/// Whether `name` is a bare program name: no path, no shell syntax, and
/// not starting with `-` or `.` (it could pass for an option or be
/// hidden). The 0.5 rule (`h7_core::run::bare`).
pub fn bare(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && (b[0].is_ascii_alphanumeric() || b[0] == b'_')
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))
}

/// The executable `name` names on `path`: only absolute entries (a
/// relative one would find a program planted in the workspace), Store
/// stubs (`WindowsApps`) skipped, on Windows only an `.exe` (a `.cmd` or
/// `.bat` would run through `cmd.exe`), elsewhere a file with an exec bit.
pub fn find_on(name: &str, path: Option<&OsStr>) -> Option<PathBuf> {
    if !bare(name) {
        return None;
    }
    let file = if cfg!(windows) && !name.to_ascii_lowercase().ends_with(".exe") {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };
    std::env::split_paths(path?)
        .filter(|dir| dir.is_absolute())
        .filter(|dir| {
            !dir.components()
                .any(|c| c.as_os_str().eq_ignore_ascii_case("WindowsApps"))
        })
        .map(|dir| dir.join(&file))
        .find(|candidate| executable(candidate))
}

/// The executable `name` names on the server's `PATH` ([`find_on`]).
pub fn find_program(name: &str) -> Option<PathBuf> {
    find_on(name, std::env::var_os("PATH").as_deref())
}

#[cfg(unix)]
fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn executable(path: &Path) -> bool {
    path.is_file()
}

/// Whether the caller may not set variable `name` (any case).
pub fn refused_env(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    REFUSED_ENV.contains(&upper.as_str()) || REFUSED_PREFIXES.iter().any(|p| upper.starts_with(p))
}

/// Why the caller's variables cannot be given to a program, if they
/// cannot: a name that is empty or holds `=` or NUL, a value with NUL, or
/// a [`refused_env`] name. The text is the `h7/bad_argument` message.
pub fn check_env<'a, I>(env: I) -> Result<(), String>
where
    I: IntoIterator<Item = (&'a String, &'a String)>,
{
    for (name, value) in env {
        if name.is_empty() || name.contains(['=', '\0']) || value.contains('\0') {
            return Err(format!("Env {name:?} is not a variable"));
        }
        if refused_env(name) {
            return Err(format!(
                "Env {name} cannot be set for a program: PATH, PATHEXT, the loader's, \
                 the interpreters' startup and git's variables would make it run other code"
            ));
        }
    }
    Ok(())
}

/// The time limit a run asks for, in milliseconds: none is
/// [`DEFAULT_TIMEOUT_MS`], more than [`MAX_TIMEOUT_MS`] is cut to it, and
/// zero is no limit a run can have (`None`, an `h7/bad_argument`).
pub fn time_limit(ms: Option<u32>) -> Option<u32> {
    match ms {
        None => Some(DEFAULT_TIMEOUT_MS),
        Some(0) => None,
        Some(ms) => Some(ms.min(MAX_TIMEOUT_MS)),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::collections::BTreeMap;
    use std::path::Component;

    use super::*;

    #[test]
    fn only_bare_names_are_programs() {
        for good in ["gh", "git", "gh.exe", "cargo", "h7-no-such-program", "_x"] {
            assert!(bare(good), "{good}");
        }
        let long = "a".repeat(65);
        for bad in [
            "",
            "../gh",
            "..",
            ".",
            "C:\\gh.exe",
            "/usr/bin/gh",
            "gh;rm",
            "gh args",
            ".hidden",
            "-helper",
            "--version",
            "a|b",
            "a&b",
            "a$b",
            "gh\0",
            long.as_str(),
        ] {
            assert!(!bare(bad), "{bad:?}");
        }
        assert!(bare(&"a".repeat(64)));
    }

    fn mark_executable(path: &Path) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        #[cfg(not(unix))]
        let _ = path;
    }

    #[test]
    fn find_takes_the_first_on_path_and_skips_store_stubs_and_scripts() {
        let temp = tempfile::tempdir().unwrap();
        let (a, b, c, store) = (
            temp.path().join("a"),
            temp.path().join("b"),
            temp.path().join("c"),
            temp.path().join("Microsoft").join("WindowsApps"),
        );
        for dir in [&a, &b, &c, &store] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let exe = if cfg!(windows) { "gh.exe" } else { "gh" };
        std::fs::write(store.join(exe), "").unwrap();
        mark_executable(&store.join(exe));
        std::fs::write(b.join(exe), "").unwrap();
        mark_executable(&b.join(exe));
        std::fs::write(c.join(exe), "").unwrap();
        mark_executable(&c.join(exe));
        // A batch file runs through cmd.exe: never taken. Elsewhere a file
        // with no exec bit is no program.
        std::fs::write(a.join("gh.cmd"), "").unwrap();
        std::fs::write(a.join("gh.bat"), "").unwrap();
        if cfg!(unix) {
            std::fs::write(a.join("gh"), "").unwrap();
        }
        let path = std::env::join_paths([&store, &a, &b, &c]).unwrap();
        assert_eq!(find_on("gh", Some(&path)), Some(b.join(exe)));
        assert_eq!(find_on("../gh", Some(&path)), None);
        assert_eq!(find_on("nope", Some(&path)), None);
        assert_eq!(find_on("gh", None), None);
        if cfg!(windows) {
            assert_eq!(find_on("gh.exe", Some(&path)), Some(b.join("gh.exe")));
        }
    }

    #[test]
    fn find_skips_relative_path_entries() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("rel");
        std::fs::create_dir_all(&dir).unwrap();
        let exe = if cfg!(windows) { "gh.exe" } else { "gh" };
        std::fs::write(dir.join(exe), "").unwrap();
        mark_executable(&dir.join(exe));
        // The same folder, spelled from the current one.
        let cwd = std::env::current_dir().unwrap();
        let ups = cwd
            .components()
            .filter(|c| matches!(c, Component::Normal(_)))
            .count();
        let mut relative = PathBuf::new();
        for _ in 0..ups {
            relative.push("..");
        }
        relative.extend(
            dir.components()
                .filter(|c| matches!(c, Component::Normal(_))),
        );
        assert!(relative.is_relative());
        let path = std::env::join_paths([&relative]).unwrap();
        if relative.join(exe).is_file() {
            assert_eq!(find_on("gh", Some(&path)), None);
        }
        let path = std::env::join_paths([&dir]).unwrap();
        assert_eq!(find_on("gh", Some(&path)), Some(dir.join(exe)));
    }

    #[test]
    fn find_program_finds_nothing_that_is_not_bare() {
        assert_eq!(find_program("../cargo"), None);
        assert_eq!(find_program("h7-no-such-program"), None);
    }

    #[test]
    fn loader_path_and_hook_variables_are_refused_in_any_case() {
        for name in [
            "PATH",
            "Path",
            "path",
            "PATHEXT",
            "pathext",
            "IFS",
            "BASH_ENV",
            "ENV",
            "env",
            "NODE_OPTIONS",
            "PYTHONPATH",
            "PYTHONSTARTUP",
            "PERL5OPT",
            "RUBYOPT",
            "GIT_SSH_COMMAND",
            "GIT_CONFIG_COUNT",
            "git_dir",
            "LD_PRELOAD",
            "ld_preload",
            "LD_LIBRARY_PATH",
            "DYLD_INSERT_LIBRARIES",
        ] {
            assert!(refused_env(name), "{name}");
        }
        for name in [
            "HOME",
            "H7_X",
            "LANG",
            "PATHS",
            "ENVIRONMENT",
            "GITHUB_TOKEN",
            "OLD_PWD",
        ] {
            assert!(!refused_env(name), "{name}");
        }
    }

    fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn bad_variables_are_refused_with_a_reason() {
        assert_eq!(check_env(&env(&[])), Ok(()));
        assert_eq!(check_env(&env(&[("H7_PROBE", "1"), ("LANG", "C")])), Ok(()));
        for bad in [
            env(&[("", "x")]),
            env(&[("A=B", "x")]),
            env(&[("A\0", "x")]),
            env(&[("A", "x\0y")]),
            env(&[("LD_PRELOAD", "x")]),
            env(&[("OK", "1"), ("PATH", "/tmp")]),
        ] {
            let why = check_env(&bad).unwrap_err();
            assert!(why.starts_with("Env "), "{why}");
        }
        let why = check_env(&env(&[("GIT_DIR", "x")])).unwrap_err();
        assert!(why.contains("GIT_DIR"), "{why}");
    }

    #[test]
    fn time_limits_default_cap_and_refuse_zero() {
        assert_eq!(time_limit(None), Some(DEFAULT_TIMEOUT_MS));
        assert_eq!(time_limit(Some(1500)), Some(1500));
        assert_eq!(time_limit(Some(MAX_TIMEOUT_MS)), Some(MAX_TIMEOUT_MS));
        assert_eq!(time_limit(Some(MAX_TIMEOUT_MS + 1)), Some(MAX_TIMEOUT_MS));
        assert_eq!(time_limit(Some(u32::MAX)), Some(MAX_TIMEOUT_MS));
        assert_eq!(time_limit(Some(0)), None);
    }
}
