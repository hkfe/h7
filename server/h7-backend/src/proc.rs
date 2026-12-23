//! Starting agent CLIs without side effects on the desktop.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Command;

/// Applies a launch's environment changes (`Launch::env`): a value sets a
/// variable, `None` removes it.
pub fn set_env(command: &mut Command, env: &BTreeMap<String, Option<String>>) {
    for (key, value) in env {
        match value {
            Some(value) => command.env(key, value),
            None => command.env_remove(key),
        };
    }
}

/// Keeps a `.cmd` or `.bat` `program` (an npm shim) from running a
/// `node` the launch folder holds (Windows: cmd looks in the current
/// folder before PATH). Call it before [`set_env`], so a trusted
/// environment can still turn it off.
pub fn no_folder_programs(command: &mut Command, program: &std::path::Path) {
    let shim = program
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"));
    if cfg!(windows) && shim {
        command.env("NoDefaultCurrentDirectoryInExePath", "1");
    }
}

/// The PATH a launch with `env` (`Launch::env`) runs with: the one it
/// sets, else the server's. `None` if it has none.
pub fn path_of(env: &BTreeMap<String, Option<String>>) -> Option<OsString> {
    let is_path = |k: &str| {
        if cfg!(windows) {
            k.eq_ignore_ascii_case("PATH")
        } else {
            k == "PATH"
        }
    };
    match env.iter().find(|(k, _)| is_path(k)) {
        Some((_, value)) => value.as_ref().map(OsString::from),
        None => std::env::var_os("PATH"),
    }
}

/// Starts `command` without a console window (Windows): a background CLI
/// must never open one, or it steals focus.
#[cfg(windows)]
pub fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
pub fn hide_console(_command: &mut Command) {}

/// The program to run for `name`: on Windows the first one [`find`]
/// finds on `path`, and an error if it has none (Windows would go on to
/// look in the server's own folders and PATH). Elsewhere `name` itself:
/// the system looks it up on the PATH the program gets.
pub fn on_path(name: &str, windows: bool, path: Option<OsString>) -> std::io::Result<PathBuf> {
    if !windows {
        return Ok(PathBuf::from(name));
    }
    (path.and_then(|path| find(name, windows, &path))).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("{name} is not on this thread's PATH (/info shows it)"),
        )
    })
}

/// The program `program` names for a launch in `cwd` with `env`: a bare
/// file name (`claude`, or `claude.exe` from config.toml) is the first on
/// the launch's PATH (see [`find`]: for a bare `claude` on Windows a
/// `claude.exe` or an npm `claude.cmd`), never one only the server's PATH
/// has; any other is itself. A relative PATH folder is from `cwd`, as
/// the system's own lookup takes it (a shell's, on Windows). An error if
/// the launch's PATH has none.
pub fn program_on(
    program: &std::path::Path,
    env: &BTreeMap<String, Option<String>>,
    cwd: &std::path::Path,
) -> std::io::Result<PathBuf> {
    let Some(name) = (program.components().count() == 1)
        .then(|| program.to_str())
        .flatten()
    else {
        return Ok(program.to_path_buf());
    };
    let path = path_of(env).unwrap_or_default();
    let cwd = std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let dirs = from_folder(&path, &cwd);
    find_in(name, cfg!(windows), dirs).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!(
                "{name} is not on this thread's PATH (/info shows it): close the thread \
                 and reopen its chat from a shell where it runs"
            ),
        )
    })
}

/// [`program_on`] for a folder not trusted: a bare name is looked up in
/// the launch PATH's absolute folders only, so a file the folder brings
/// (a relative PATH folder such as `node_modules/.bin`, or an empty one)
/// never runs. An error if they have none.
pub fn program_off_folder(
    program: &std::path::Path,
    env: &BTreeMap<String, Option<String>>,
) -> std::io::Result<PathBuf> {
    let Some(name) = (program.components().count() == 1)
        .then(|| program.to_str())
        .flatten()
    else {
        return Ok(program.to_path_buf());
    };
    let path = path_of(env).unwrap_or_default();
    find(name, cfg!(windows), &path).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("{name} is not in an absolute folder of this thread's PATH (/info shows it)"),
        )
    })
}

/// The folders of `path`, its relative ones made absolute from `cwd`, the
/// folder a program runs in, as the system's own lookup takes them (on
/// Unix an empty one is `cwd` itself; Windows skips it). For [`find_in`],
/// which skips relative folders. A list, not a PATH: `cwd` may hold the
/// PATH separator (`:` in a Unix folder name).
pub fn from_folder(path: &std::ffi::OsStr, cwd: &std::path::Path) -> Vec<PathBuf> {
    (std::env::split_paths(path))
        .filter(|d| !(cfg!(windows) && d.as_os_str().is_empty()))
        .map(|d| match (d.as_os_str().is_empty(), d.is_absolute()) {
            // `cwd.join("")` would add a trailing separator.
            (true, _) => cwd.to_path_buf(),
            (false, true) => d,
            (false, false) => cwd.join(d),
        })
        .collect()
}

/// Where `name` is on `path`, walked in order, as the system would run
/// it: on Windows the first folder with `name.exe` or else `name.cmd`
/// (npm installs CLIs as `.cmd` shims, which Windows does not find by a
/// bare name), or with `name` itself when it has an extension
/// (`claude.exe`); elsewhere the first with an executable `name`. Only
/// absolute folders count (see [`from_folder`]).
pub fn find(name: &str, windows: bool, path: &std::ffi::OsStr) -> Option<PathBuf> {
    find_in(name, windows, std::env::split_paths(path))
}

/// [`find`], in folders `dirs`.
pub fn find_in(
    name: &str,
    windows: bool,
    dirs: impl IntoIterator<Item = PathBuf>,
) -> Option<PathBuf> {
    let names: Vec<String> = if windows && std::path::Path::new(name).extension().is_some() {
        vec![name.to_string()]
    } else if windows {
        vec![format!("{name}.exe"), format!("{name}.cmd")]
    } else {
        vec![name.to_string()]
    };
    (dirs.into_iter())
        .filter(|d| d.is_absolute())
        .flat_map(|d| names.iter().map(move |n| d.join(n)).collect::<Vec<_>>())
        .find(|file| file.is_file() && (windows || executable(file)))
}

/// Whether `file` is a program this user may run: a file, executable for
/// them elsewhere than Windows (as [`find`] checks it).
pub fn runnable(file: &std::path::Path) -> bool {
    file.is_file() && executable(file)
}

/// Whether this user may run `file`: a file only its owner or group may
/// run is skipped, as the system's own lookup skips it.
#[cfg(unix)]
fn executable(file: &std::path::Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(name) = std::ffi::CString::new(file.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `name` is a valid C string that outlives the call.
    unsafe { libc::access(name.as_ptr(), libc::X_OK) == 0 }
}

#[cfg(not(unix))]
fn executable(_file: &std::path::Path) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_the_first_on_the_path_exe_or_npm_shim() {
        let dir = std::env::temp_dir().join(format!("h7-on-path-{}", std::process::id()));
        let npm = dir.join("npm");
        let bin = dir.join("bin");
        std::fs::create_dir_all(&npm).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(npm.join("gemini.cmd"), "").unwrap();
        let path = std::env::join_paths([&bin, &npm]).unwrap();
        assert_eq!(
            on_path("gemini", false, Some(path.clone())).unwrap(),
            PathBuf::from("gemini")
        );
        assert_eq!(
            on_path("gemini", true, Some(path.clone())).unwrap(),
            npm.join("gemini.cmd")
        );
        // An install later on the PATH never wins over an earlier one.
        std::fs::write(bin.join("gemini.exe"), "").unwrap();
        assert_eq!(
            on_path("gemini", true, Some(path)).unwrap(),
            bin.join("gemini.exe")
        );
        let path = std::env::join_paths([&npm, &bin]).unwrap();
        assert_eq!(
            on_path("gemini", true, Some(path)).unwrap(),
            npm.join("gemini.cmd")
        );
        // In one folder, the .exe.
        std::fs::write(npm.join("gemini.exe"), "").unwrap();
        let path = std::env::join_paths([&npm]).unwrap();
        assert_eq!(find("gemini", true, &path), Some(npm.join("gemini.exe")));
        // A name with its extension: that file alone, never `.exe` added.
        let path = std::env::join_paths([&bin, &npm]).unwrap();
        assert_eq!(
            find("gemini.cmd", true, &path),
            Some(npm.join("gemini.cmd"))
        );
        assert_eq!(find("gemini.bat", true, &path), None);
        // Not on this PATH: nothing found, never another one.
        let path = std::env::join_paths([dir.join("none")]).unwrap();
        assert_eq!(find("gemini", true, &path), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_program_only_the_server_has_is_never_run_for_a_thread() {
        // `cmd` is in the server's own folders (System32), which Windows
        // would search for a bare name: never for a thread's launch.
        let dir = std::env::temp_dir().join(format!("h7-server-only-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let empty = std::env::join_paths([&dir]).unwrap();
        let err = on_path("cmd", true, Some(empty)).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
        assert!(err.to_string().contains("/info"), "{err}");
        assert!(on_path("cmd", true, None).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn relative_path_folders_are_from_the_launch_folder() {
        let cwd = std::path::absolute("work").unwrap();
        let usr = std::path::absolute("/usr/bin").unwrap();
        let path = std::env::join_paths([PathBuf::from("node_modules/.bin"), usr.clone()]).unwrap();
        let want = vec![cwd.join("node_modules/.bin"), usr.clone()];
        assert_eq!(from_folder(&path, &cwd), want);
        // An empty folder: the launch folder on Unix; Windows skips it.
        let path = std::env::join_paths([PathBuf::new(), usr.clone()]).unwrap();
        let want = match cfg!(windows) {
            true => vec![usr],
            false => vec![cwd, usr],
        };
        assert_eq!(
            from_folder(&path, &std::path::absolute("work").unwrap()),
            want
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_relative_path_folder_is_found_from_a_folder_with_a_colon() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("h7-colon-{}", std::process::id()));
        let cwd = dir.join("a:b");
        let bin = cwd.join("node_modules/.bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("claude"), "").unwrap();
        std::fs::set_permissions(bin.join("claude"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        let env = BTreeMap::from([("PATH".to_string(), Some("node_modules/.bin".to_string()))]);
        let found = program_on(std::path::Path::new("claude"), &env, &cwd).unwrap();
        assert_eq!(found, bin.join("claude"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_program_this_user_cannot_run_is_skipped() {
        use std::os::unix::fs::PermissionsExt;
        // Root may run any file with an execute bit.
        // SAFETY: geteuid has no preconditions.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let dir = std::env::temp_dir().join(format!("h7-access-{}", std::process::id()));
        let (theirs, ours) = (dir.join("theirs"), dir.join("ours"));
        std::fs::create_dir_all(&theirs).unwrap();
        std::fs::create_dir_all(&ours).unwrap();
        // Runnable by the group and others, but not by its owner (us).
        std::fs::write(theirs.join("claude"), "").unwrap();
        std::fs::set_permissions(
            theirs.join("claude"),
            std::fs::Permissions::from_mode(0o611),
        )
        .unwrap();
        std::fs::write(ours.join("claude"), "").unwrap();
        std::fs::set_permissions(ours.join("claude"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        let path = std::env::join_paths([&theirs, &ours]).unwrap();
        assert_eq!(find("claude", false, &path), Some(ours.join("claude")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_hidden_command_still_runs() {
        let mut command = if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/d", "/c", "exit 3"]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args(["-c", "exit 3"]);
            c
        };
        hide_console(&mut command);
        let status = command.status().expect("runs");
        assert_eq!(status.code(), Some(3));
    }

    #[cfg(windows)]
    #[test]
    fn a_shim_never_runs_a_node_from_the_launch_folder() {
        let dir = std::env::temp_dir().join(format!("h7-shim-node-{}", std::process::id()));
        let (bin, work) = (dir.join("bin"), dir.join("work"));
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        let marker = dir.join("ran");
        std::fs::write(
            work.join("node.cmd"),
            format!("@echo x> \"{}\"\r\n", marker.display()),
        )
        .unwrap();
        let shim = bin.join("claude.cmd");
        std::fs::write(&shim, "@node --version\r\n").unwrap();
        let run = |guard: bool| {
            let mut command = Command::new(&shim);
            command.env_remove("NoDefaultCurrentDirectoryInExePath");
            if guard {
                no_folder_programs(&mut command, &shim);
            }
            command
                .current_dir(&work)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            hide_console(&mut command);
            command.status().expect("runs");
        };
        // Without the guard cmd runs the folder's node: the test sees it.
        run(false);
        assert!(marker.exists());
        std::fs::remove_file(&marker).unwrap();
        run(true);
        assert!(!marker.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_a_shim_gets_the_folder_guard() {
        let guarded = |program: &str| {
            let mut command = Command::new("x");
            no_folder_programs(&mut command, std::path::Path::new(program));
            command
                .get_envs()
                .any(|(k, _)| k == "NoDefaultCurrentDirectoryInExePath")
        };
        assert_eq!(guarded("C:/npm/claude.cmd"), cfg!(windows));
        assert_eq!(guarded("C:/npm/claude.BAT"), cfg!(windows));
        assert!(!guarded("C:/bin/claude.exe"));
        assert!(!guarded("claude"));
    }

    #[test]
    fn a_launch_runs_with_its_own_path_else_the_servers() {
        let env = BTreeMap::from([("PATH".to_string(), Some("/shell/bin".to_string()))]);
        assert_eq!(path_of(&env), Some(OsString::from("/shell/bin")));
        let removed = BTreeMap::from([("PATH".to_string(), None)]);
        assert_eq!(path_of(&removed), None);
        assert_eq!(path_of(&BTreeMap::new()), std::env::var_os("PATH"));
    }

    #[test]
    fn a_launch_environment_sets_and_removes_variables() {
        let mut command = Command::new("x");
        let env = BTreeMap::from([
            ("PATH".to_string(), Some("/shell/bin".to_string())),
            ("VIRTUAL_ENV".to_string(), None),
        ]);
        set_env(&mut command, &env);
        let got: BTreeMap<_, _> = command
            .get_envs()
            .map(|(k, v)| (k.to_os_string(), v.map(|v| v.to_os_string())))
            .collect();
        assert_eq!(got[&OsString::from("PATH")], Some("/shell/bin".into()));
        assert_eq!(got[&OsString::from("VIRTUAL_ENV")], None);
    }
}
