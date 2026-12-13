//! Linux and other free Unix desktops: freedesktop notifications through `notify-send` (libnotify)
//! or `gdbus` (GLib), and the clipboard through wl-clipboard (Wayland) or xclip / xsel (X11).

use crate::Notification;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotifyPlan {
    NotifySend,
    Gdbus,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClipboardPlan {
    Wayland,
    Xclip,
    Xsel,
    None,
}

pub(crate) fn notify_plan(has_program: &dyn Fn(&str) -> bool) -> NotifyPlan {
    if has_program("notify-send") {
        NotifyPlan::NotifySend
    } else if has_program("gdbus") {
        NotifyPlan::Gdbus
    } else {
        NotifyPlan::None
    }
}

pub(crate) fn clipboard_plan(
    has_env: &dyn Fn(&str) -> bool,
    has_program: &dyn Fn(&str) -> bool,
) -> ClipboardPlan {
    if has_env("WAYLAND_DISPLAY") && has_program("wl-copy") && has_program("wl-paste") {
        return ClipboardPlan::Wayland;
    }
    if has_env("DISPLAY") {
        if has_program("xclip") {
            return ClipboardPlan::Xclip;
        }
        if has_program("xsel") {
            return ClipboardPlan::Xsel;
        }
    }
    ClipboardPlan::None
}

/// A GVariant text-format string literal: single quotes, with `\`, `'` and control characters
/// escaped, so `gdbus` reads exactly the text and nothing else.
pub(crate) fn gvariant_string(text: &str) -> String {
    let mut out = String::from("'");
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// `Notify(app_name, replaces_id, app_icon, summary, body, actions, hints, expire_timeout)`;
/// gdbus reads the types from the service's introspection.
pub(crate) fn gdbus_args(n: &Notification) -> Vec<String> {
    let mut args: Vec<String> = [
        "call",
        "--session",
        "--dest",
        "org.freedesktop.Notifications",
        "--object-path",
        "/org/freedesktop/Notifications",
        "--method",
        "org.freedesktop.Notifications.Notify",
        "'H7'",
        "0",
        "''",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    args.push(gvariant_string(&n.title));
    args.push(gvariant_string(&n.body));
    args.extend(["[]", "{}", "5000"].map(String::from));
    args
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) struct LinuxOs;

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    use super::*;
    use crate::native::command::{run, run_quiet};
    use crate::{OsBackend, OsError};

    fn has_program(name: &str) -> bool {
        use std::os::unix::fs::PermissionsExt;
        // `which` without the crate: an executable file in a directory of PATH.
        std::env::var_os("PATH").is_some_and(|path| {
            std::env::split_paths(&path).any(|dir| {
                std::fs::metadata(dir.join(name))
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            })
        })
    }

    fn has_env(key: &str) -> bool {
        std::env::var_os(key).is_some_and(|v| !v.is_empty())
    }

    fn no_clipboard() -> OsError {
        OsError::Unsupported("no wl-copy/wl-paste (Wayland) or xclip/xsel (X11)".into())
    }

    impl OsBackend for LinuxOs {
        fn notify(&self, n: &Notification) -> Result<(), OsError> {
            match notify_plan(&has_program) {
                NotifyPlan::NotifySend => run(
                    "notify-send",
                    &["-a", "H7", "--", &n.title, &n.body],
                    None,
                    &[],
                )
                .map(drop),
                NotifyPlan::Gdbus => {
                    let args = gdbus_args(n);
                    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
                    run("gdbus", &refs, None, &[]).map(drop)
                }
                NotifyPlan::None => Err(OsError::Unsupported(
                    "no notify-send or gdbus (install libnotify-bin or libnotify)".into(),
                )),
            }
        }

        fn clipboard_get(&self) -> Result<String, OsError> {
            match clipboard_plan(&has_env, &has_program) {
                ClipboardPlan::Wayland => run("wl-paste", &["--no-newline"], None, &[]),
                ClipboardPlan::Xclip => {
                    run("xclip", &["-selection", "clipboard", "-out"], None, &[])
                }
                ClipboardPlan::Xsel => run("xsel", &["--clipboard", "--output"], None, &[]),
                ClipboardPlan::None => Err(no_clipboard()),
            }
        }

        fn clipboard_set(&self, text: &str) -> Result<(), OsError> {
            match clipboard_plan(&has_env, &has_program) {
                ClipboardPlan::Wayland => run_quiet("wl-copy", &[], Some(text), &[]),
                ClipboardPlan::Xclip => run_quiet(
                    "xclip",
                    &["-selection", "clipboard", "-in"],
                    Some(text),
                    &[],
                ),
                ClipboardPlan::Xsel => {
                    run_quiet("xsel", &["--clipboard", "--input"], Some(text), &[])
                }
                ClipboardPlan::None => Err(no_clipboard()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn programs(list: &'static [&'static str]) -> impl Fn(&str) -> bool {
        move |p| list.contains(&p)
    }

    #[test]
    fn notifications_prefer_notify_send_then_gdbus() {
        assert_eq!(
            notify_plan(&programs(&["notify-send", "gdbus"])),
            NotifyPlan::NotifySend
        );
        assert_eq!(notify_plan(&programs(&["gdbus"])), NotifyPlan::Gdbus);
        assert_eq!(notify_plan(&programs(&[])), NotifyPlan::None);
    }

    #[test]
    fn the_clipboard_follows_the_session_kind() {
        let wayland = |k: &str| k == "WAYLAND_DISPLAY";
        let x11 = |k: &str| k == "DISPLAY";
        let all = programs(&["wl-copy", "wl-paste", "xclip", "xsel"]);
        assert_eq!(clipboard_plan(&wayland, &all), ClipboardPlan::Wayland);
        assert_eq!(clipboard_plan(&x11, &all), ClipboardPlan::Xclip);
        assert_eq!(
            clipboard_plan(&x11, &programs(&["xsel"])),
            ClipboardPlan::Xsel
        );
        // Wayland without wl-clipboard, but XWayland's DISPLAY too: X11 tools work.
        let both = |k: &str| k == "WAYLAND_DISPLAY" || k == "DISPLAY";
        assert_eq!(
            clipboard_plan(&both, &programs(&["xclip"])),
            ClipboardPlan::Xclip
        );
        assert_eq!(
            clipboard_plan(&wayland, &programs(&["xclip"])),
            ClipboardPlan::None
        );
        assert_eq!(clipboard_plan(&|_| false, &all), ClipboardPlan::None);
    }

    #[test]
    fn gvariant_strings_are_quoted_and_escaped() {
        assert_eq!(gvariant_string("plain"), "'plain'");
        assert_eq!(gvariant_string("it's \\ok"), r"'it\'s \\ok'");
        assert_eq!(gvariant_string("a\nb\u{1}"), r"'a\nb\u0001'");
    }

    #[test]
    fn gdbus_arguments_follow_the_notify_signature() {
        let n = Notification {
            title: "T'".into(),
            body: "B".into(),
        };
        assert_eq!(
            gdbus_args(&n),
            [
                "call",
                "--session",
                "--dest",
                "org.freedesktop.Notifications",
                "--object-path",
                "/org/freedesktop/Notifications",
                "--method",
                "org.freedesktop.Notifications.Notify",
                "'H7'",
                "0",
                "''",
                r"'T\''",
                "'B'",
                "[]",
                "{}",
                "5000",
            ]
        );
    }
}
