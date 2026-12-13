//! The lines H7 writes to the CLI's stdin.

use std::collections::BTreeMap;

use serde_json::{Value, json};

/// How the user answered an approval.
#[derive(Debug, Clone, PartialEq)]
pub enum Approval {
    /// Run the tool with the input Claude asked about.
    Allow,
    /// Run the tool with this input instead.
    AllowEdited(Value),
    /// Do not run it; Claude sees the reason.
    Deny(String),
}

pub fn user_message(text: &str) -> String {
    json!({"type": "user", "message": {"role": "user", "content": text}}).to_string()
}

pub fn approval(request_id: &str, input: &Value, approval: &Approval) -> String {
    let decision = match approval {
        Approval::Allow => json!({"behavior": "allow", "updatedInput": input}),
        Approval::AllowEdited(edited) => json!({"behavior": "allow", "updatedInput": edited}),
        Approval::Deny(reason) => json!({"behavior": "deny", "message": reason}),
    };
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

fn control_response(request_id: &str, decision: Value) -> String {
    json!({
        "type": "control_response",
        "response": {"subtype": "success", "request_id": request_id, "response": decision}
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(line: String) -> Value {
        serde_json::from_str(&line).unwrap()
    }

    #[test]
    fn user_message_line() {
        assert_eq!(
            parsed(user_message("hi")),
            json!({"type": "user", "message": {"role": "user", "content": "hi"}})
        );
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
    fn answer_adds_answers_to_the_input() {
        let input = json!({"questions": []});
        let answers = BTreeMap::from([("Which?".to_string(), "Blue".to_string())]);
        let line = parsed(answer("q1", &input, &answers));
        let updated = &line["response"]["response"]["updatedInput"];
        assert_eq!(updated["answers"]["Which?"], "Blue");
        assert!(updated["questions"].is_array());
    }
}
