//! The lines H7 writes to the CLI's stdin.

use std::collections::BTreeMap;

use h7_backend_contract::{Approval, Image, Precheck};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Sent once per process, distinct from the numbered `h7-1`, `h7-2`, ... requests.
pub const INITIALIZE_ID: &str = "h7-initialize";

/// Hook event names as the CLI spells them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum HookEvent {
    PreToolUse,
    PostToolUse,
    UserPromptSubmit,
    Stop,
    SubagentStop,
    PreCompact,
    SessionStart,
    SessionEnd,
    Notification,
    #[serde(other)]
    Unknown,
}

impl HookEvent {
    /// Every hook H7 registers. Not `SessionEnd`: H7 closes `claude`'s
    /// stdin to stop it, so it could not answer, and the CLI would wait.
    pub const ALL: &[HookEvent] = &[
        HookEvent::PreToolUse,
        HookEvent::PostToolUse,
        HookEvent::UserPromptSubmit,
        HookEvent::Stop,
        HookEvent::SubagentStop,
        HookEvent::PreCompact,
        HookEvent::SessionStart,
        HookEvent::Notification,
    ];
}

/// Starts the control protocol. Each event takes a list of matchers: H7
/// registers one that matches every call (`matcher: null`) with one
/// callback, `h7-<Event>`. It sends `null` for no hooks, as the SDK does.
pub fn initialize(hooks: &[HookEvent]) -> String {
    let matchers: BTreeMap<_, _> = hooks
        .iter()
        .filter(|&&event| event != HookEvent::Unknown)
        .map(|event| {
            // The variant's name is the CLI's.
            let id = format!("h7-{event:?}");
            (event, json!([{"matcher": null, "hookCallbackIds": [id]}]))
        })
        .collect();
    let hooks = (!matchers.is_empty()).then_some(matchers);
    control_request(
        INITIALIZE_ID,
        json!({"subtype": "initialize", "hooks": hooks}),
    )
}

/// The answer to a `hook_callback`: success, with no change. The
/// request id is echoed as the CLI wrote it.
pub fn hook_answer(request_id: impl Serialize) -> String {
    json!({
        "type": "control_response",
        "response": {"subtype": "success", "request_id": request_id, "response": {}}
    })
    .to_string()
}

/// The answer to a `PreToolUse` callback, from H7's hooks: pass is no
/// change; ask makes the CLI ask for approval (`can_use_tool`); deny
/// stops the call, and the agent sees the reason.
pub fn precheck_answer(request_id: &str, precheck: &Precheck) -> String {
    let decision = |decision: &str, reason: Option<&str>| {
        let mut out = json!({"hookEventName": "PreToolUse", "permissionDecision": decision});
        if let Some(reason) = reason {
            out["permissionDecisionReason"] = json!(reason);
        }
        json!({"hookSpecificOutput": out})
    };
    let response = match precheck {
        Precheck::Pass => json!({}),
        Precheck::Ask => decision("ask", None),
        Precheck::Deny(reason) => decision("deny", Some(reason)),
    };
    control_response(request_id, response)
}

/// A plain text message from the user.
pub fn user_message(text: &str) -> String {
    json!({"type": "user", "message": {"role": "user", "content": text}}).to_string()
}

/// A message with images: content blocks, the images first, then the text.
pub fn user_message_with(text: &str, images: &[Image]) -> String {
    if images.is_empty() {
        return user_message(text);
    }
    let mut content: Vec<Value> = (images.iter())
        .map(|image| {
            json!({"type": "image", "source": {"type": "base64",
                   "media_type": image.media_type, "data": image.data}})
        })
        .collect();
    content.push(json!({"type": "text", "text": text}));
    json!({"type": "user", "message": {"role": "user", "content": content}}).to_string()
}

/// The answer to a `can_use_tool` request: allow, allow edited, or deny.
pub fn approval(request_id: &str, input: &Value, approval: &Approval) -> String {
    approval_setting_mode(request_id, input, approval, None)
}

/// An approval that, when it allows, also switches the session's
/// permission mode to `mode` (how the host takes Claude out of plan mode
/// when the user approves its plan). A deny never switches.
pub fn approval_setting_mode(
    request_id: &str,
    input: &Value,
    approval: &Approval,
    mode: Option<&str>,
) -> String {
    let mut decision = match approval {
        Approval::Allow => json!({"behavior": "allow", "updatedInput": input}),
        Approval::AllowEdited(edited) => json!({"behavior": "allow", "updatedInput": edited}),
        Approval::Deny(reason) => json!({"behavior": "deny", "message": reason}),
    };
    if let Some(mode) = mode
        && decision["behavior"] == "allow"
    {
        decision["updatedPermissions"] =
            json!([{"type": "setMode", "mode": mode, "destination": "session"}]);
    }
    control_response(request_id, decision)
}

/// Answers an AskUserQuestion request: an allow whose input carries
/// `answers` (question text to the chosen label).
pub fn answer(request_id: &str, input: &Value, answers: &BTreeMap<String, String>) -> String {
    let mut input = if input.is_object() {
        input.clone()
    } else {
        json!({})
    };
    input["answers"] = json!(answers);
    control_response(
        request_id,
        json!({"behavior": "allow", "updatedInput": input}),
    )
}

/// A control request H7 starts (`interrupt`, `set_model`, `set_permission_mode`).
pub fn control_request(request_id: &str, request: Value) -> String {
    json!({"type": "control_request", "request_id": request_id, "request": request}).to_string()
}

/// An error answer to control request `request_id` of the CLI: the CLI
/// fails what it asked for and goes on. The request id is echoed as the
/// CLI wrote it.
pub fn control_error(request_id: impl Serialize, error: &str) -> String {
    json!({
        "type": "control_response",
        "response": {"subtype": "error", "request_id": request_id, "error": error}
    })
    .to_string()
}

fn control_response(request_id: &str, decision: Value) -> String {
    json!({
        "type": "control_response",
        "response": {"subtype": "success", "request_id": request_id, "response": decision}
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn parsed(line: String) -> Value {
        serde_json::from_str(&line).unwrap()
    }

    #[test]
    fn a_precheck_answers_no_change_ask_or_deny_with_the_reason() {
        let answer = |p: Precheck| parsed(precheck_answer("cli-3", &p))["response"].clone();
        let pass = answer(Precheck::Pass);
        assert_eq!(pass["subtype"], "success");
        assert_eq!(pass["request_id"], "cli-3");
        assert_eq!(pass["response"], json!({}));
        assert_eq!(
            answer(Precheck::Ask)["response"],
            json!({"hookSpecificOutput": {"hookEventName": "PreToolUse",
                   "permissionDecision": "ask"}})
        );
        assert_eq!(
            answer(Precheck::Deny("guard: no .env".into()))["response"],
            json!({"hookSpecificOutput": {"hookEventName": "PreToolUse",
                   "permissionDecision": "deny",
                   "permissionDecisionReason": "guard: no .env"}})
        );
    }

    #[test]
    fn initialize_without_hooks() {
        assert_eq!(
            parsed(initialize(&[])),
            json!({"type": "control_request", "request_id": "h7-initialize",
                   "request": {"subtype": "initialize", "hooks": null}})
        );
    }

    #[test]
    fn hook_names_round_trip_and_unknown_events_are_skipped() {
        let hooks: Vec<HookEvent> =
            serde_json::from_str(r#"["PreToolUse","SubagentStop","FutureEvent"]"#).unwrap();
        assert_eq!(
            hooks,
            [
                HookEvent::PreToolUse,
                HookEvent::SubagentStop,
                HookEvent::Unknown
            ]
        );
        assert_eq!(
            parsed(initialize(&hooks))["request"]["hooks"],
            json!({
                "PreToolUse": [{"matcher": null, "hookCallbackIds": ["h7-PreToolUse"]}],
                "SubagentStop": [{"matcher": null, "hookCallbackIds": ["h7-SubagentStop"]}]
            })
        );
        let all = parsed(initialize(HookEvent::ALL));
        assert_eq!(all["request"]["hooks"].as_object().unwrap().len(), 8);
        // H7 closes stdin to stop `claude`, so it could never answer SessionEnd.
        assert!(!HookEvent::ALL.contains(&HookEvent::SessionEnd));
        assert!(all["request"]["hooks"].get("SessionEnd").is_none());
    }

    #[test]
    fn a_hook_is_answered_with_no_change() {
        assert_eq!(
            parsed(hook_answer("r1")),
            json!({"type": "control_response",
                   "response": {"subtype": "success", "request_id": "r1", "response": {}}})
        );
    }

    #[test]
    fn user_message_line() {
        assert_eq!(
            parsed(user_message("hi")),
            json!({"type": "user", "message": {"role": "user", "content": "hi"}})
        );
    }

    // Item 5: images go as base64 content blocks, before the text.
    #[test]
    fn a_message_with_images_is_content_blocks() {
        let png = Image {
            media_type: "image/png".into(),
            data: "iVBORw0K".into(),
        };
        assert_eq!(
            parsed(user_message_with("what is in [Image #1]?", &[png])),
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "iVBORw0K"}},
                {"type": "text", "text": "what is in [Image #1]?"}
            ]}})
        );
        assert_eq!(user_message_with("hi", &[]), user_message("hi"));
    }

    #[test]
    fn allow_echoes_the_input_and_deny_carries_the_reason() {
        let input = json!({"command": "ls"});
        let allow = parsed(approval("r1", &input, &Approval::Allow));
        assert_eq!(allow["response"]["request_id"], "r1");
        assert_eq!(allow["response"]["response"]["updatedInput"], input);
        let edited = parsed(approval(
            "r1",
            &input,
            &Approval::AllowEdited(json!({"command": "pwd"})),
        ));
        assert_eq!(
            edited["response"]["response"]["updatedInput"]["command"],
            "pwd"
        );
        let deny = parsed(approval("r1", &input, &Approval::Deny("no".into())));
        assert_eq!(
            deny["response"]["response"],
            json!({"behavior": "deny", "message": "no"})
        );
    }

    #[test]
    fn an_allow_can_switch_the_mode_and_a_deny_never_does() {
        let input = json!({"plan": "do it"});
        let allow = parsed(approval_setting_mode(
            "r1",
            &input,
            &Approval::Allow,
            Some("default"),
        ));
        assert_eq!(
            allow["response"]["response"]["updatedPermissions"],
            json!([{"type": "setMode", "mode": "default", "destination": "session"}])
        );
        assert_eq!(allow["response"]["response"]["updatedInput"], input);
        let deny = parsed(approval_setting_mode(
            "r1",
            &input,
            &Approval::Deny("no".into()),
            Some("default"),
        ));
        assert_eq!(
            deny["response"]["response"],
            json!({"behavior": "deny", "message": "no"})
        );
        let plain = parsed(approval("r1", &input, &Approval::Allow));
        assert!(
            plain["response"]["response"]
                .get("updatedPermissions")
                .is_none()
        );
    }

    #[test]
    fn answer_adds_answers_to_the_input() {
        let input = json!({"questions": []});
        let answers = BTreeMap::from([("Which?".to_string(), "Blue".to_string())]);
        let line = parsed(answer("q1", &input, &answers));
        let updated = &line["response"]["response"]["updatedInput"];
        assert_eq!(updated["answers"]["Which?"], "Blue");
        assert!(updated["questions"].is_array());
    }

    #[test]
    fn answer_replaces_a_non_object_input_and_any_old_answers() {
        let answers = BTreeMap::from([("Which?".to_string(), "Blue".to_string())]);
        let line = parsed(answer("q1", &json!(null), &answers));
        assert_eq!(
            line["response"]["response"]["updatedInput"],
            json!({"answers": {"Which?": "Blue"}})
        );
        let stale = json!({"questions": [], "answers": {"Old?": "Red"}});
        let line = parsed(answer("q1", &stale, &answers));
        assert_eq!(
            line["response"]["response"]["updatedInput"]["answers"],
            json!({"Which?": "Blue"})
        );
    }

    #[test]
    fn a_control_error_names_its_request_and_error() {
        assert_eq!(
            parsed(control_error("req-1", "no such tool")),
            json!({"type": "control_response",
                   "response": {"subtype": "error", "request_id": "req-1",
                                "error": "no such tool"}})
        );
    }
}

/// Randomized tests: every line is one line of JSON that carries what it
/// was given, whatever the strings hold.
#[cfg(test)]
mod props {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::history::fuzz::value;
    use proptest::prelude::*;

    /// One JSON object on one line: the CLI reads stdin a line at a time.
    fn one_line(line: &str) -> Result<Value, TestCaseError> {
        prop_assert!(!line.contains('\n') && !line.contains('\r'), "{:?}", line);
        let parsed: Value = serde_json::from_str(line).unwrap();
        prop_assert!(parsed.is_object());
        Ok(parsed)
    }

    fn approval_of() -> impl Strategy<Value = Approval> {
        prop_oneof![
            Just(Approval::Allow),
            value().prop_map(Approval::AllowEdited),
            any::<String>().prop_map(Approval::Deny),
        ]
    }

    proptest! {
        #![proptest_config(h7_test_support::prop::config(32))]

        #[test]
        fn any_hook_name_reads(name in prop_oneof![
            any::<String>(),
            "PreToolUse|PostToolUse|UserPromptSubmit|Stop|SubagentStop|PreCompact|SessionStart|SessionEnd|Notification",
        ]) {
            let event: HookEvent = serde_json::from_value(json!(name)).unwrap();
            if event != HookEvent::Unknown {
                prop_assert_eq!(format!("{event:?}"), name.as_str());
                prop_assert_eq!(serde_json::to_value(event).unwrap(), json!(format!("{event:?}")));
            }
            let _ = serde_json::from_str::<HookEvent>(&name);
        }

        #[test]
        fn initialize_registers_each_known_hook_once(
            hooks in prop::collection::vec(prop::sample::select(vec![
                HookEvent::PreToolUse, HookEvent::PostToolUse, HookEvent::UserPromptSubmit,
                HookEvent::Stop, HookEvent::SubagentStop, HookEvent::PreCompact,
                HookEvent::SessionStart, HookEvent::SessionEnd, HookEvent::Notification,
                HookEvent::Unknown,
            ]), 0..12),
        ) {
            let line = one_line(&initialize(&hooks))?;
            let known: std::collections::BTreeSet<_> =
                hooks.iter().filter(|&&h| h != HookEvent::Unknown).collect();
            let registered = &line["request"]["hooks"];
            if known.is_empty() {
                prop_assert_eq!(registered, &Value::Null);
            } else {
                prop_assert_eq!(registered.as_object().unwrap().len(), known.len());
                for event in known {
                    let id = format!("h7-{event:?}");
                    prop_assert_eq!(&registered[format!("{event:?}")][0]["hookCallbackIds"][0], &json!(id));
                }
            }
        }

        #[test]
        fn messages_carry_their_text_and_images(
            text in any::<String>(),
            images in prop::collection::vec((any::<String>(), any::<String>()), 0..3),
        ) {
            let images: Vec<Image> = images
                .into_iter()
                .map(|(media_type, data)| Image { media_type, data })
                .collect();
            let line = one_line(&user_message_with(&text, &images))?;
            let content = &line["message"]["content"];
            if images.is_empty() {
                prop_assert_eq!(content, &json!(text));
            } else {
                let blocks = content.as_array().unwrap();
                prop_assert_eq!(blocks.len(), images.len() + 1);
                for (block, image) in blocks.iter().zip(&images) {
                    prop_assert_eq!(&block["source"]["data"], &json!(image.data));
                    prop_assert_eq!(&block["source"]["media_type"], &json!(image.media_type));
                }
                prop_assert_eq!(&blocks[images.len()]["text"], &json!(text));
            }
        }

        #[test]
        fn answers_to_the_cli_carry_their_request_id(
            id in any::<String>(),
            input in value(),
            decision in approval_of(),
            mode in proptest::option::of(any::<String>()),
            answers in prop::collection::btree_map(any::<String>(), any::<String>(), 0..4),
            error in any::<String>(),
        ) {
            for line in [
                approval_setting_mode(&id, &input, &decision, mode.as_deref()),
                answer(&id, &input, &answers),
                hook_answer(&id),
                control_error(&id, &error),
            ] {
                let line = one_line(&line)?;
                prop_assert_eq!(&line["response"]["request_id"], &json!(id));
            }
            let line = one_line(&approval_setting_mode(&id, &input, &decision, mode.as_deref()))?;
            let response = &line["response"]["response"];
            match &decision {
                Approval::Allow => prop_assert_eq!(&response["updatedInput"], &input),
                Approval::AllowEdited(edited) => prop_assert_eq!(&response["updatedInput"], edited),
                Approval::Deny(reason) => {
                    prop_assert_eq!(&response["message"], &json!(reason));
                    prop_assert!(response.get("updatedPermissions").is_none());
                }
            }
            let line = one_line(&answer(&id, &input, &answers))?;
            prop_assert_eq!(&line["response"]["response"]["updatedInput"]["answers"], &json!(answers));
            let line = one_line(&control_request(&id, input.clone()))?;
            prop_assert_eq!(&line["request_id"], &json!(id));
            prop_assert_eq!(&line["request"], &input);
        }
    }
}
