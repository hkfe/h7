//! Whether this process runs in the user's desktop session. The server is auto-started by the
//! first window and may outlive it, run over SSH, or run on a headless box; a window is where
//! the user is. Both ask this before reaching for native APIs.

/// Where the process runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Session {
    /// Native notifications and the clipboard reach the user.
    Desktop,
    /// Over SSH: the desktop (if any) is on the other machine; terminal escapes reach it.
    Ssh,
    /// No desktop at all (a server or container console).
    Headless,
}

/// From this process's environment.
pub fn session() -> Session {
    session_from(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty()))
}

/// `has(name)`: whether the environment variable `name` is set and not empty.
pub fn session_from(has: impl Fn(&str) -> bool) -> Session {
    if has("SSH_CONNECTION") || has("SSH_TTY") {
        return Session::Ssh;
    }
    if cfg!(any(windows, target_os = "macos")) || has("WAYLAND_DISPLAY") || has("DISPLAY") {
        Session::Desktop
    } else {
        Session::Headless
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(keys: &'static [&'static str]) -> Session {
        session_from(|key| keys.contains(&key))
    }

    #[test]
    fn ssh_wins_everywhere() {
        assert_eq!(with(&["SSH_CONNECTION", "DISPLAY"]), Session::Ssh);
        assert_eq!(with(&["SSH_TTY"]), Session::Ssh);
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn windows_and_macos_always_have_a_desktop() {
        assert_eq!(with(&[]), Session::Desktop);
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    #[test]
    fn elsewhere_a_display_makes_a_desktop() {
        assert_eq!(with(&[]), Session::Headless);
        assert_eq!(with(&["DISPLAY"]), Session::Desktop);
        assert_eq!(with(&["WAYLAND_DISPLAY"]), Session::Desktop);
    }
}
