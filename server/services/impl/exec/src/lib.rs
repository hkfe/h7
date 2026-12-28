//! The exec service: runs a program the grant names, found on the
//! server's `PATH` by its bare name and started directly (never through a
//! shell), in a folder the Warden resolved, with a cleared environment, a
//! time limit, capped output, and no console window or prompt.
//!
//! A program the grant names is trusted with what it can do. The service
//! refuses the variables known to make the child load other code than
//! the program (`PATH`, the home and config folders, the loader's, the
//! interpreters' and runtimes' startup hooks, git's and cargo's). The list
//! is a deny-list, so it cannot be complete, and a program's own arguments
//! can still make it run other code (git's `-c core.sshCommand=...`, a
//! cargo build script). That is why `run` is I0, and at I1 only for a
//! plugin the person let run commands when they installed it
//! (`consent:exec`). An allow-list of
//! variables is the later, stricter policy.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

mod service;
mod spawn;

pub use service::Exec;

/// The most of stdout and of stderr kept; the rest is read and dropped.
pub const MAX_OUTPUT: usize = 4 * 1024 * 1024;
/// A run's time limit when it gives none, and the most it may give.
pub const DEFAULT_TIMEOUT_MS: u32 = 60_000;
pub const MAX_TIMEOUT_MS: u32 = 600_000;

/// Variables the caller may not set, compared without case: they would
/// make the program (or what it starts) load other code. The home folders
/// are here because git and others read config (hooks, pagers, aliases)
/// from them.
const REFUSED_ENV: &[&str] = &[
    "PATH",
    "PATHEXT",
    "HOME",
    "USERPROFILE",
    "SYSTEMROOT",
    "COMSPEC",
    "IFS",
    "BASH_ENV",
    "ENV",
    "SHELLOPTS",
    "BASHOPTS",
    "PS4",
    "EDITOR",
    "VISUAL",
    "GCONV_PATH",
    "NODE_OPTIONS",
    "NODE_PATH",
    "PYTHONPATH",
    "PYTHONSTARTUP",
    "PYTHONHOME",
    "PYTHONUSERBASE",
    "PERL5OPT",
    "PERL5LIB",
    "RUBYOPT",
    "RUBYLIB",
    "LUA_INIT",
];
/// Prefixes of refused variables: the loader's, git's, cargo's and
/// rustc's, the JVM's, .NET's, and the XDG config folders.
const REFUSED_PREFIXES: &[&str] = &[
    "LD_", "DYLD_", "GIT_", "CARGO_", "RUSTC", "JAVA_", "_JAVA_", "DOTNET_", "COR_", "CORECLR_",
    "XDG_",
];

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
pub(crate) fn refused_env(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    REFUSED_ENV.contains(&upper.as_str()) || REFUSED_PREFIXES.iter().any(|p| upper.starts_with(p))
}

/// Why a caller's variable cannot be given to a program. The text is the
/// `h7/bad_argument` message; it names the variable, never its value.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum EnvError {
    /// The name is empty or holds `=` or NUL, or the value holds NUL.
    #[error("Env {name:?} is not a variable")]
    Malformed { name: String },
    /// A [`refused_env`] name.
    #[error(
        "Env {name} cannot be set for a program: PATH, the home and config folders, \
         the loader's, the interpreters' and runtimes' startup, git's and cargo's \
         variables would make it run other code"
    )]
    Refused { name: String },
}

/// Why the caller's variables cannot be given to a program, if they
/// cannot: a name that is empty or holds `=` or NUL, a value with NUL, or
/// a [`refused_env`] name.
pub(crate) fn check_env<'a, I>(env: I) -> Result<(), EnvError>
where
    I: IntoIterator<Item = (&'a String, &'a String)>,
{
    for (name, value) in env {
        if name.is_empty() || name.contains(['=', '\0']) || value.contains('\0') {
            return Err(EnvError::Malformed { name: name.clone() });
        }
        if refused_env(name) {
            return Err(EnvError::Refused { name: name.clone() });
        }
    }
    Ok(())
}

/// The time limit a run asks for, in milliseconds: none is
/// [`DEFAULT_TIMEOUT_MS`], more than [`MAX_TIMEOUT_MS`] is cut to it, and
/// zero is no limit a run can have (`None`, an `h7/bad_argument`).
pub(crate) fn time_limit(ms: Option<u32>) -> Option<u32> {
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
        // Under the current folder, so a relative spelling of it reaches
        // the file on every platform (the temp folder can be on another
        // drive than the current one on Windows).
        let cwd = std::env::current_dir().unwrap();
        let temp = tempfile::tempdir_in(&cwd).unwrap();
        let dir = temp.path().join("rel");
        std::fs::create_dir_all(&dir).unwrap();
        let exe = if cfg!(windows) { "gh.exe" } else { "gh" };
        std::fs::write(dir.join(exe), "").unwrap();
        mark_executable(&dir.join(exe));
        // The same folder, spelled from the current one.
        let relative = dir.strip_prefix(&cwd).unwrap().to_path_buf();
        assert!(relative.is_relative());
        assert!(relative.join(exe).is_file());
        let path = std::env::join_paths([&relative]).unwrap();
        assert_eq!(find_on("gh", Some(&path)), None);
        let dotted = Path::new(".").join(&relative);
        let path = std::env::join_paths([&dotted]).unwrap();
        assert_eq!(find_on("gh", Some(&path)), None);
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
            // The home and config folders: git reads hooks, pagers and
            // aliases from config found there.
            "HOME",
            "home",
            "USERPROFILE",
            "XDG_CONFIG_HOME",
            "SYSTEMROOT",
            "COMSPEC",
            // Interpreters', runtimes' and toolchains' code paths and hooks.
            "PERL5LIB",
            "RUBYLIB",
            "NODE_PATH",
            "PYTHONHOME",
            "PYTHONUSERBASE",
            "JAVA_TOOL_OPTIONS",
            "_JAVA_OPTIONS",
            "DOTNET_STARTUP_HOOKS",
            "COR_ENABLE_PROFILING",
            "COR_PROFILER_PATH",
            "CORECLR_PROFILER_PATH",
            "RUSTC_WRAPPER",
            "RUSTC",
            "CARGO_BUILD_RUSTC_WRAPPER",
            "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER",
            "GCONV_PATH",
            "EDITOR",
            "VISUAL",
            "SHELLOPTS",
            "BASHOPTS",
            "PS4",
            "LUA_INIT",
        ] {
            assert!(refused_env(name), "{name}");
        }
        for name in [
            "H7_X",
            "LANG",
            "TEMP",
            "TMP",
            "PATHS",
            "ENVIRONMENT",
            "GITHUB_TOKEN",
            "OLD_PWD",
            "HOMEBREW_NO_ANALYTICS",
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
            let why = check_env(&bad).unwrap_err().to_string();
            assert!(why.starts_with("Env "), "{why}");
        }
        assert_eq!(
            check_env(&env(&[("A=B", "x")])),
            Err(EnvError::Malformed { name: "A=B".into() })
        );
        let refused = check_env(&env(&[("GIT_DIR", "secret-value")])).unwrap_err();
        assert_eq!(
            refused,
            EnvError::Refused {
                name: "GIT_DIR".into()
            }
        );
        let why = refused.to_string();
        assert!(why.contains("GIT_DIR"), "{why}");
        // The message names the variable, never its value.
        assert!(!why.contains("secret-value"), "{why}");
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
