//! Properties of the scrubber: scrubbing twice changes nothing more, and
//! planted secrets and user names never come out.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_lua::Scrubber;
use proptest::prelude::*;

thread_local! {
    static SCRUBBER: Scrubber = Scrubber::new().unwrap();
}

fn scrub(text: &str) -> String {
    SCRUBBER.with(|s| s.scrub(text, &[]).unwrap())
}

const WORDS: &[&str] = &[
    "the",
    "build",
    "failed",
    "at",
    "line",
    "12",
    "cargo",
    "test",
    "-p",
    "h7-server",
    "see",
    "src/main.rs",
    "ok",
    "and",
    "C:/work/x.rs",
    "max_tokens",
    "1200",
    "--release",
    "#42",
];

fn ordinary() -> impl Strategy<Value = String> {
    prop::collection::vec(prop::sample::select(WORDS), 0..12).prop_map(|w| w.join(" "))
}

fn alnum(n: usize) -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop::sample::select(b"abcdefghijklmnopqrstuvwxyz0123456789".as_slice()),
        n,
    )
    .prop_map(|b| String::from_utf8(b).unwrap())
}

fn upper(n: usize) -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop::sample::select(b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789".as_slice()),
        n,
    )
    .prop_map(|b| String::from_utf8(b).unwrap())
}

/// A secret in a shape the scrubber knows.
fn secret() -> impl Strategy<Value = String> {
    prop_oneof![
        alnum(36).prop_map(|s| format!("ghp_{s}")),
        (upper(20), alnum(12)).prop_map(|(a, b)| format!("github_pat_11{a}_{b}")),
        alnum(24).prop_map(|s| format!("sk-ant-api03-{s}")),
        (alnum(12), alnum(12), alnum(16)).prop_map(|(a, b, c)| format!("eyJ{a}.eyJ{b}.{c}")),
        upper(16).prop_map(|s| format!("AKIA{s}")),
        (alnum(6), alnum(5)).prop_map(|(a, b)| format!("{a}.x@{b}.example.com")),
    ]
}

/// A user name: plain, with a space, or not ASCII.
fn name() -> impl Strategy<Value = String> {
    let word = |chars: &'static str| {
        let chars: Vec<char> = chars.chars().collect();
        prop::collection::vec(prop::sample::select(chars), 3..9)
            .prop_map(|c| c.into_iter().collect::<String>())
    };
    let latin = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
    prop_oneof![
        word(latin),
        (word(latin), word(latin)).prop_map(|(a, b)| format!("{a} {b}")),
        (word(latin), word("éèüöäñçøåÉÜ")).prop_map(|(a, b)| format!("{a}{b}")),
        word("田中山本佐藤鈴木高橋"),
    ]
    .prop_filter("not a shared folder", |n| {
        let words: Vec<String> = n.to_lowercase().split(' ').map(String::from).collect();
        // Nor a word the texts around it have (it would go from them too).
        // The scrubber's words end at any byte that is not a letter or a
        // digit: `max_tokens` holds the words `max` and `tokens`.
        let taken = |w: &String| {
            [
                "public", "default", "shared", "all", "proj", "users", "home", "by",
            ]
            .contains(&w.as_str())
                || WORDS
                    .iter()
                    .flat_map(|x| x.split(|c: char| c.is_ascii() && !c.is_ascii_alphanumeric()))
                    .any(|x| x.eq_ignore_ascii_case(w))
        };
        !words.iter().any(taken)
    })
}

proptest! {
    #[test]
    fn scrubbing_twice_changes_nothing_more(
        before in ordinary(),
        secret in secret(),
        name in name(),
        after in ordinary(),
    ) {
        let text = format!("{before} {secret} C:\\Users\\{name}\\proj by {name} {after}");
        let once = scrub(&text);
        prop_assert_eq!(scrub(&once), once.clone());
    }

    #[test]
    fn planted_secrets_never_survive(before in ordinary(), secret in secret(), after in ordinary()) {
        let out = scrub(&format!("{before} {secret} {after}"));
        prop_assert!(!out.contains(&secret), "{} kept in {}", secret, out);
    }

    #[test]
    fn windows_homes_and_their_users_never_survive(name in name(), words in ordinary()) {
        let text = format!(r"C:\Users\{name}\proj: {words}, by {name}");
        let out = scrub(&text);
        prop_assert_eq!(out, format!(r"~\proj: {}, by <user>", scrub(&words)));
    }

    // A Unix home path ends at a space (`/home/Ann Lee/x` is read as
    // `/home/Ann`), so only names without one.
    #[test]
    fn unix_homes_and_their_users_never_survive(
        name in name().prop_filter("no space", |n| !n.contains(' ')),
        words in ordinary(),
    ) {
        let text = format!("/home/{name}/x: {words}, by {name}");
        let out = scrub(&text);
        prop_assert_eq!(out, format!("~/x: {}, by <user>", scrub(&words)));
    }
}

#[test]
fn json_numbers_and_keys_stay() {
    let s = Scrubber::new().unwrap();
    let mut v = serde_json::json!({"input_tokens": 12, "jane@example.com": ["ghp_abcdefghijklmnopqrstuvwxyz0123456789"]});
    s.scrub_json(&mut v, &[]).unwrap();
    assert_eq!(
        v,
        serde_json::json!({"input_tokens": 12, "jane@example.com": ["<token>"]})
    );
}
