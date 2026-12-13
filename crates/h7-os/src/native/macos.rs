//! macOS: `osascript` for notifications (the text is passed as argv to `on run argv`, so no
//! AppleScript is ever built from it) and `pbcopy` / `pbpaste` for the clipboard.

use crate::Notification;

pub(crate) fn notify_args(n: &Notification) -> Vec<String> {
    [
        "-e",
        "on run argv",
        "-e",
        "display notification (item 2 of argv) with title (item 1 of argv)",
        "-e",
        "end run",
        // Ends osascript's options: a title starting with `-` is an argument, not a flag.
        "--",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .chain([n.title.clone(), n.body.clone()])
    .collect()
}

#[cfg(target_os = "macos")]
pub(crate) struct MacOs;

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use crate::native::command::run;
    use crate::{OsBackend, OsError};

    /// pbcopy and pbpaste take bytes in the locale's encoding: UTF-8 here. `LC_ALL` wins over
    /// any `LC_CTYPE` or `LANG` the server inherited.
    const UTF8: [(&str, &str); 1] = [("LC_ALL", "en_US.UTF-8")];

    impl OsBackend for MacOs {
        fn notify(&self, n: &Notification) -> Result<(), OsError> {
            let args = notify_args(n);
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            run("osascript", &refs, None, &[]).map(drop)
        }
        fn clipboard_get(&self) -> Result<String, OsError> {
            run("pbpaste", &[], None, &UTF8)
        }
        fn clipboard_set(&self, text: &str) -> Result<(), OsError> {
            run("pbcopy", &[], Some(text), &UTF8).map(drop)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_travels_as_arguments_never_as_script() {
        let n = Notification {
            title: "a\" & do shell script \"x".into(),
            body: "b".into(),
        };
        let args = notify_args(&n);
        assert_eq!(
            args[..7],
            [
                "-e",
                "on run argv",
                "-e",
                "display notification (item 2 of argv) with title (item 1 of argv)",
                "-e",
                "end run",
                "--"
            ]
        );
        assert_eq!(args[7], "a\" & do shell script \"x"); // a plain argv item, not source
        assert_eq!(args[8], "b");
    }
}
