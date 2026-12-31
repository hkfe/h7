//! Loud once (error codes spec 11): the once key, the counts and the
//! 5-minute summary, and who hears about a problem.

#![allow(clippy::unwrap_used)]

use h7_errors::once::{H7_VERSION, OnceBook, OnceKey, SUMMARY_MS, Seen, heard};
use h7_errors::{Fixer, Retry, Severity};

fn refused(plugin: &str, tool: &str, version: &str) -> OnceKey {
    OnceKey::of(
        "h7/plugin_refused",
        |f| match f {
            "plugin" => Some(plugin.to_string()),
            "tool" => Some(tool.to_string()),
            _ => None,
        },
        version,
    )
}

#[test]
fn the_key_is_the_code_the_once_fields_and_the_version() {
    let key = refused("git", "git:read", "1.0.0");
    assert_eq!(key.code(), "h7/plugin_refused");
    assert_eq!(key.values(), ["git", "git:read"]);
    assert_eq!(key.version(), "1.0.0");
    // A field the spec does not name in `once` is not in the key.
    let other = OnceKey::of("h7/plugin_refused", |_| Some("x".into()), "1.0.0");
    assert_eq!(other.values(), ["x", "x"]);
    let plain = OnceKey::of("h7/internal", |_| Some("x".into()), H7_VERSION);
    assert!(plain.values().is_empty(), "no once: the code and version");
}

#[test]
fn the_id_is_stable_and_differs_by_value_and_version() {
    let a = refused("git", "git:read", "1.0.0");
    assert_eq!(a.id(), refused("git", "git:read", "1.0.0").id());
    assert!(a.id().starts_with("once-"));
    assert_ne!(a.id(), refused("git", "git:write", "1.0.0").id());
    assert_ne!(a.id(), refused("git", "git:read", "1.1.0").id());
    // Parts are length-prefixed: moving text between them changes the id.
    let ab = OnceKey::new("h7/x", &["a", "b"], |f| Some(f.into()), "1");
    let joined = OnceKey::new(
        "h7/x",
        &["a", "b"],
        |f| (f == "a").then(|| "ab".into()),
        "1",
    );
    assert_ne!(ab.id(), joined.id());
}

#[test]
fn three_hundred_occurrences_are_one_first_and_one_summary_per_five_minutes() {
    let mut book = OnceBook::new(8);
    let key = refused("git", "git:write", "1.0.0");
    let mut seen = Vec::new();
    // One a second for 300 s: inside the first 5 minutes.
    for i in 0..300u64 {
        seen.push(book.record(&key, i * 1000, || "first"));
    }
    assert_eq!(seen[0], Seen::First);
    assert!(seen[1..].iter().all(|s| *s == Seen::Counted));
    let (count, value) = book.get(&key).unwrap();
    assert_eq!(
        (count.count, count.first_ms, count.last_ms),
        (300, 0, 299_000)
    );
    assert_eq!(*value, "first", "the first keeps its value");
    // At 5 minutes the count grew: one summary, then counted again.
    assert_eq!(book.record(&key, SUMMARY_MS, || "x"), Seen::Summary(301));
    assert_eq!(book.record(&key, SUMMARY_MS + 1, || "x"), Seen::Counted);
    assert_eq!(
        book.record(&key, 2 * SUMMARY_MS, || "x"),
        Seen::Summary(303)
    );
}

#[test]
fn a_cleared_key_is_heard_again_and_a_full_book_only_counts() {
    let mut book = OnceBook::new(1);
    let a = refused("git", "git:read", "1.0.0");
    let b = refused("git", "git:write", "1.0.0");
    assert_eq!(book.record(&a, 0, || ()), Seen::First);
    assert_eq!(book.record(&b, 0, || ()), Seen::Counted);
    assert_eq!((book.len(), book.over()), (1, 1));
    book.clear();
    assert_eq!(book.over(), 0);
    assert_eq!(book.record(&a, 1, || ()), Seen::First);
    book.retain(|k| k.version() == "2.0.0");
    assert!(book.is_empty());
}

#[test]
fn who_hears_follows_the_fixer_and_who_asked() {
    use Fixer::{Author, H7, Nobody, Person};
    let h = |fixer, severity, retry, asked| heard(fixer, severity, retry, asked);
    let asked = h(Person, Severity::Error, Retry::No, true);
    assert!(
        asked.reply && !asked.notice && !asked.folds,
        "a caller is answered"
    );
    let warn = h(Person, Severity::Warn, Retry::No, false);
    assert!(warn.notice && !warn.notify && warn.folds);
    let info = h(Person, Severity::Info, Retry::No, false);
    assert!(info.notify && !info.notice);
    let author = h(Author, Severity::Error, Retry::No, true);
    assert!(author.reply && author.plugin_log);
    let author = h(Author, Severity::Error, Retry::No, false);
    assert!(author.plugin_log && author.notice && !author.reply);
    let bug = h(H7, Severity::Error, Retry::No, false);
    assert!(bug.notice && !bug.plugin_log);
    assert!(h(Nobody, Severity::Warn, Retry::Yes, true).reply);
    assert!(!h(Nobody, Severity::Warn, Retry::Auto, true).reply);
    let quiet = h(Nobody, Severity::Error, Retry::Yes, false);
    assert!(!quiet.reply && !quiet.notice && !quiet.notify && !quiet.plugin_log);
}
