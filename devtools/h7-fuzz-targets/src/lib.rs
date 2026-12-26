//! The same byte inputs run under libFuzzer and in workspace tests.

pub mod backends;
pub mod contract;

use h7_core::rules::{Rule, floor_permits};
use serde::Deserialize;
use serde_json::Value;

/// One stream per input, so later lines see earlier session state.
pub fn claude_lines(data: &[u8]) {
    let mut parser = h7_claude::Parser::new();
    for line in data.split(|&byte| byte == b'\n') {
        parser.line(&String::from_utf8_lossy(line));
    }
}

pub fn lenient_json(data: &[u8]) {
    let _ = h7_claude::json::lenient(&String::from_utf8_lossy(data));
}

/// Check both the rule this request would produce and a saved rule,
/// even one that would be dropped when loading a kept thread.
pub fn rules(data: &[u8]) {
    let Ok(request) = serde_json::from_slice::<Value>(data) else {
        return;
    };
    let Some(tool) = request["tool"].as_str() else {
        return;
    };
    let input = &request["input"];
    let permitted = floor_permits(tool, input);
    let offered = Rule::for_request(tool, input);
    let saved = Rule::deserialize(&request["rule"]).ok();
    for rule in offered.into_iter().chain(saved) {
        let valid = rule.is_valid();
        if rule.allows(tool, input) {
            assert!(permitted, "rule allowed a request below the floor");
            assert!(valid, "invalid rule allowed a request");
        }
    }
}

thread_local! {
    /// One scrubber per thread: loading the Luau module is the slow part.
    static SCRUBBER: h7_lua::Scrubber = match h7_lua::Scrubber::new() {
        Ok(scrubber) => scrubber,
        Err(e) => panic!("the scrubber does not load: {e}"),
    };
}

/// Any text, scrubbed twice, without a panic. (Scrubbing is not
/// idempotent on any text: `/home//home/x` is `/home/~` once and `~`
/// twice, as a replaced path can make a new one; the idempotence of its
/// own outputs is a property test in h7-lua.) An error, a deadline on a
/// huge input say, is an answer, not a crash.
pub fn scrub(data: &[u8]) {
    SCRUBBER.with(|scrubber| {
        if let Ok(once) = scrubber.scrub(&String::from_utf8_lossy(data), &[]) {
            let _ = scrubber.scrub(&once, &[]);
        }
    });
}

/// Placeholder until a plugin host harness can run the Lua API in isolation.
pub fn lua_api(_data: &[u8]) {}
