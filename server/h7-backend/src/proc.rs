//! Starting agent CLIs without side effects on the desktop.

use std::process::Command;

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
