//! What a person did in a plugin's UI (`plugin.ui_event`, spec 9.6), as the
//! page may send it: the plugin's own address is checked by the gate, and
//! here that it is one of the five kinds of input, on a node of a mount,
//! within the server's limits. The server gives it only to a handler that
//! the plugin's tree has at that node. The words typed are never repeated
//! in a refusal.

use std::collections::HashSet;

use crate::wire::pb::{self, Bad};

const KINDS: [&str; 5] = ["press", "toggle", "select", "change", "submit"];

/// The server's: a mount's id and a tree's text in bytes; its 64 levels, a
/// node's index in four digits each.
const MAX_ID: usize = 128;
const MAX_PATH: usize = 64 * 5;
const MAX_VALUE: usize = 128 * 1024;

/// Why the event in `args` does not pass; `threads` are those this window
/// follows.
pub fn check(args: &[u8], threads: &HashSet<String>) -> Result<(), String> {
    let read = |n: u64| {
        pb::text_at(args, n).map_err(|Bad(why)| format!("an unreadable plugin event: {why}"))
    };
    let (mount, path, kind, value, thread) = (read(1)?, read(2)?, read(3)?, read(4)?, read(5)?);
    let must = |ok: bool, why: &str| if ok { Ok(()) } else { Err(why.to_string()) };
    must(
        !mount.is_empty() && mount.len() <= MAX_ID,
        "a plugin event is for one mount",
    )?;
    // Empty: the tree's top.
    let index = |i: &str| !i.is_empty() && i.bytes().all(|b| b.is_ascii_digit());
    must(
        path.is_empty() || (path.len() <= MAX_PATH && path.split('.').all(index)),
        "a plugin event is for one node, by its path",
    )?;
    must(
        KINDS.contains(&kind),
        "the app sends a plugin no other kind of event",
    )?;
    must(
        value.len() <= MAX_VALUE,
        "a plugin event has a longer value than a plugin takes",
    )?;
    must(
        thread.is_empty() || threads.contains(thread),
        "a plugin event names only a thread this window has open",
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::wire::pb::put_bytes;

    fn event(fields: &[(u64, &str)]) -> Result<(), String> {
        let mut args = Vec::new();
        for (n, text) in fields {
            put_bytes(&mut args, *n, text.as_bytes());
        }
        check(&args, &HashSet::from(["h7://ann/box/thread/1".to_string()]))
    }

    #[test]
    fn each_kind_of_input_passes() {
        for (kind, value) in [
            ("press", ""),
            ("toggle", "true"),
            ("select", "eu"),
            ("change", "h"),
            ("submit", ""),
        ] {
            let fields = [(1, "main"), (2, "0.12.3"), (3, kind), (4, value)];
            assert_eq!(event(&fields), Ok(()), "{kind}");
        }
        // The top of the tree, with the thread on screen.
        let top = [(1, "main"), (3, "press"), (5, "h7://ann/box/thread/1")];
        assert_eq!(event(&top), Ok(()));
        let long = "x".repeat(MAX_VALUE);
        assert_eq!(event(&[(1, "m"), (3, "change"), (4, &long)]), Ok(()));
    }

    #[test]
    fn what_is_no_input_is_refused() {
        let id = "m".repeat(MAX_ID + 1);
        let deep = vec!["0"; 200].join(".");
        for fields in [
            vec![(3, "press")],
            vec![(1, id.as_str()), (3, "press")],
            vec![(1, "m")],
            vec![(1, "m"), (3, "key")],
            vec![(1, "m"), (3, "Press")],
            vec![(1, "m"), (2, "0..1"), (3, "press")],
            vec![(1, "m"), (2, "../x"), (3, "press")],
            vec![(1, "m"), (2, deep.as_str()), (3, "press")],
            vec![(1, "m"), (3, "press"), (5, "h7://ann/box/thread/2")],
        ] {
            assert!(event(&fields).is_err(), "{fields:?}");
        }
        assert!(check(&[0xff], &HashSet::new()).is_err());
    }

    #[test]
    fn what_was_typed_is_not_in_the_refusal() {
        let said = format!("hunter2{}", "x".repeat(MAX_VALUE));
        let why = event(&[(1, "m"), (3, "change"), (4, &said)]).unwrap_err();
        assert!(!why.contains("hunter2"));
    }
}
