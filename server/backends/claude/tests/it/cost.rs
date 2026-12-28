#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The contract's `TurnEnded.cost_usd` is what one turn cost; Claude Code
//! reports what its process has cost so far.

use h7_backend_claude::{Parser, TurnCosts};
use h7_backend_contract::{EventBody, LineHandler};

fn result(total: f64) -> String {
    format!(
        r#"{{"type":"result","subtype":"success","is_error":false,"duration_ms":1,"session_id":"s","total_cost_usd":{total},"usage":{{"input_tokens":1,"output_tokens":1}}}}"#
    )
}

/// The main agent's turn costs, in order, for `lines` read by one process.
fn turn_costs(lines: &[String]) -> Vec<Option<f64>> {
    let mut costs = TurnCosts::new(Parser::new());
    lines
        .iter()
        .flat_map(|line| costs.line(line))
        .filter_map(|e| match e.body {
            EventBody::TurnEnded { cost_usd, .. } if e.agent.is_none() => Some(cost_usd),
            _ => None,
        })
        .collect()
}

#[test]
fn each_turn_costs_what_it_added_to_the_process_total() {
    let got = turn_costs(&[result(0.25), result(0.75), result(1.0)]);
    assert_eq!(got, [Some(0.25), Some(0.5), Some(0.25)]);
}

#[test]
fn a_total_that_starts_again_is_all_the_turns() {
    assert_eq!(
        turn_costs(&[result(0.5), result(0.25)]),
        [Some(0.5), Some(0.25)]
    );
}

#[test]
fn a_turn_with_no_cost_reported_keeps_none_and_the_next_counts_from_the_last_total() {
    let none = r#"{"type":"result","subtype":"success","is_error":false,"duration_ms":1,"session_id":"s","usage":{"input_tokens":1,"output_tokens":1}}"#;
    let got = turn_costs(&[result(0.25), none.to_owned(), result(0.75)]);
    assert_eq!(got, [Some(0.25), None, Some(0.5)]);
}

#[test]
fn a_recorded_session_adds_up_to_its_last_total() {
    let lines: Vec<String> = include_str!("../fixtures/steer_stop.jsonl")
        .lines()
        .map(str::to_owned)
        .collect();
    let costs = turn_costs(&lines);
    assert_eq!(costs.len(), 3);
    let sum: f64 = costs.iter().flatten().sum();
    assert!((sum - 0.075_703_2).abs() < 1e-9, "{sum}");
}
