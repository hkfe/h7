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

/// The program to run for `name`: `name` itself, or on Windows without a
/// `name.exe` on `path`, the first `name.cmd` there. Windows finds a bare
/// program only as an `.exe`, and npm installs CLIs as `.cmd` shims. Only
/// absolute folders count.
pub fn on_path(name: &str, windows: bool, path: Option<OsString>) -> PathBuf {
    let bare = PathBuf::from(name);
    let Some(path) = path.filter(|_| windows) else {
        return bare;
    };
    let folders: Vec<PathBuf> = std::env::split_paths(&path)
        .filter(|d| d.is_absolute())
        .collect();
    if folders
        .iter()
        .any(|d| d.join(format!("{name}.exe")).is_file())
    {
        return bare;
    }
    (folders.into_iter())
        .map(|d| d.join(format!("{name}.cmd")))
        .find(|c| c.is_file())
        .unwrap_or(bare)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_npm_shim_is_found_only_on_windows_without_an_exe() {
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
        std::fs::write(bin.join("gemini.exe"), "").unwrap();
        assert_eq!(on_path("gemini", true, Some(path)), PathBuf::from("gemini"));
        assert_eq!(on_path("gemini", true, None), PathBuf::from("gemini"));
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
