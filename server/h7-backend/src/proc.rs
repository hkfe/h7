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
/// finds on `path`, else `name` itself. Elsewhere `name` itself: the
/// system looks it up on the PATH the program gets.
pub fn on_path(name: &str, windows: bool, path: Option<OsString>) -> PathBuf {
    (path.filter(|_| windows))
        .and_then(|path| find(name, windows, &path))
        .unwrap_or_else(|| PathBuf::from(name))
}

/// Where `name` is on `path`, walked in order, as the system would run
/// it: on Windows the first folder with `name.exe` or else `name.cmd`
/// (npm installs CLIs as `.cmd` shims, which Windows does not find by a
/// bare name); elsewhere the first with an executable `name`. Only
/// absolute folders count.
pub fn find(name: &str, windows: bool, path: &std::ffi::OsStr) -> Option<PathBuf> {
    let names: Vec<String> = if windows {
        vec![format!("{name}.exe"), format!("{name}.cmd")]
    } else {
        vec![name.to_string()]
    };
    (std::env::split_paths(path))
        .filter(|d| d.is_absolute())
        .flat_map(|d| names.iter().map(move |n| d.join(n)).collect::<Vec<_>>())
        .find(|file| file.is_file() && (windows || executable(file)))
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
            on_path("gemini", false, Some(path.clone())),
            PathBuf::from("gemini")
        );
        assert_eq!(
            on_path("gemini", true, Some(path.clone())),
            npm.join("gemini.cmd")
        );
        // An install later on the PATH never wins over an earlier one.
        std::fs::write(bin.join("gemini.exe"), "").unwrap();
        assert_eq!(on_path("gemini", true, Some(path)), bin.join("gemini.exe"));
        let path = std::env::join_paths([&npm, &bin]).unwrap();
        assert_eq!(on_path("gemini", true, Some(path)), npm.join("gemini.cmd"));
        // In one folder, the .exe.
        std::fs::write(npm.join("gemini.exe"), "").unwrap();
        let path = std::env::join_paths([&npm]).unwrap();
        assert_eq!(find("gemini", true, &path), Some(npm.join("gemini.exe")));
        // Not on this PATH: nothing found, never another one.
        let path = std::env::join_paths([dir.join("none")]).unwrap();
        assert_eq!(find("gemini", true, &path), None);
        assert_eq!(on_path("gemini", true, None), PathBuf::from("gemini"));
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
