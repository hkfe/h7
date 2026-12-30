#![allow(clippy::unwrap_used, clippy::expect_used)]

//! What H7 reads from a backend's own status command. The texts are written
//! from the programs' public documentation and source, not recorded.

use h7_backend_runtime::login::{Billing, SignedIn, Status, read_status};

#[test]
fn only_a_clear_answer_says_signed_in_or_signed_out() {
    use Billing::{PerToken, Plan};
    use SignedIn::{No, Unknown, Yes};
    let none = Billing::Unknown;
    let plan = r#"{"loggedIn": true, "authMethod": "claude.ai", "email": "a@b.example"}"#;
    let noisy = format!("Warning: {{old}} file\n{plan}\n");
    let warned = format!("a new version is out\n{plan}\nbye");
    for (stdout, stderr, success, want) in [
        (plan, "", true, (Yes, Plan)),
        (&*warned, "", true, (Yes, Plan)),
        (
            r#"{"loggedIn":true,"authMethod":"api_key"}"#,
            "",
            true,
            (Yes, PerToken),
        ),
        (
            r#"{"loggedIn":true,"authMethod":"new"}"#,
            "",
            true,
            (Yes, none),
        ),
        (r#"{"loggedIn":true}"#, "", true, (Yes, none)),
        (
            r#"{"loggedIn":true,"authMethod":null}"#,
            "",
            true,
            (Yes, none),
        ),
        (
            r#"{"loggedIn":true,"authMethod":"oauth_token"}"#,
            "",
            true,
            (Yes, Plan),
        ),
        (
            r#"{"loggedIn":true,"authMethod":"api_key_helper"}"#,
            "",
            true,
            (Yes, PerToken),
        ),
        (
            r#"{"loggedIn":true,"authMethod":"third_party","apiProvider":"x"}"#,
            "",
            true,
            (Yes, PerToken),
        ),
        (
            "a notice\n{\n  \"loggedIn\": false\n}\nbye",
            "",
            false,
            (No, none),
        ),
        (r#"{"loggedIn":tr"#, "", true, (Unknown, none)),
        // Only stdout answers with JSON.
        ("", plan, true, (Unknown, none)),
        (
            r#"{"loggedIn":false,"authMethod":"none"}"#,
            "",
            false,
            (No, none),
        ),
        // It says yes and fails: that is no answer.
        (plan, "", false, (Unknown, none)),
        (r#"{"loggedIn":"yes"}"#, "", true, (Unknown, none)),
        (r#"{"email":"a@b.example"}"#, "", true, (Unknown, none)),
        (&*noisy, "", true, (Unknown, none)),
        ("", "Logged in using ChatGPT\n", true, (Yes, Plan)),
        (
            "Logged in using an API key - sk-x***y",
            "",
            true,
            (Yes, PerToken),
        ),
        ("", "Logged in using access token", true, (Yes, none)),
        ("", "Not logged in\n", false, (No, none)),
        ("Not logged in", "", false, (No, none)),
        ("", "Logged in using something new", true, (Yes, none)),
        ("", "warning: x\nNot logged in\n", false, (No, none)),
        // The same exit code as "Not logged in".
        (
            "",
            "Error checking login status: denied",
            false,
            (Unknown, none),
        ),
        (
            "",
            "Error checking login status: Not logged in to the disk",
            false,
            (Unknown, none),
        ),
        ("", "Not logged in to the disk", false, (Unknown, none)),
        ("", "Logged in using ChatGPT", false, (Unknown, none)),
        ("", "", false, (Unknown, none)),
        ("", "", true, (Unknown, none)),
        ("}{", "", true, (Unknown, none)),
    ] {
        let read = read_status(stdout, stderr, success);
        assert_eq!(read, want, "{stdout} {stderr} {success}");
    }
}

#[test]
fn a_status_does_not_print_the_person_when_it_is_logged() {
    let status = Status {
        signed_in: SignedIn::Yes,
        billing: Billing::Plan,
        text: "a@b.example".into(),
    };
    assert!(!format!("{status:?}").contains("a@b.example"));
}

#[test]
fn a_person_is_named_only_when_the_program_names_one_who_is_signed_in() {
    for (text, want) in [
        (
            r#"{"loggedIn":true,"email":"a@b.example"}"#,
            Some("a@b.example"),
        ),
        (
            r#"{"loggedIn":true,"email":" a@b.example\u001b[2J","orgName":"Acme\n"}"#,
            Some("a@b.example[2J (Acme)"),
        ),
        (r#"{"loggedIn":true,"email":"","orgName":"Acme"}"#, None),
        (r#"{"loggedIn":true,"email":null}"#, None),
        (r#"{"loggedIn":true,"authMethod":"api_key"}"#, None),
        ("Logged in using ChatGPT", None),
        ("", None),
    ] {
        let mut status = Status {
            signed_in: SignedIn::Yes,
            billing: Billing::Unknown,
            text: text.to_owned(),
        };
        assert_eq!(status.person().as_deref(), want, "{text}");
        for not_sure in [SignedIn::No, SignedIn::Unknown] {
            status.signed_in = not_sure;
            assert_eq!(status.person(), None, "{text}");
        }
    }
}
