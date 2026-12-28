//! The backend contract suite over the Claude Code parser, on both stacks
//! it runs in:
//! - `claude_contract`: as the backend makes it (`ClaudeBackend::parser`:
//!   the stream-json parser in `Lines`);
//! - `claude_keyed_contract`: as a session runs it (`ClaudeDriver`:
//!   `Lines<AgentKeys<Parser>>`, which re-keys subagent ids).
//!
//! The suite fixes the clock (`ParserOptions::now_ms`), so rate-limit
//! lines read the same on every run.
//!
//! Fixtures: every stream in `tests/fixtures/*.jsonl` and every
//! `devtools/fake-claude/scenarios/*/fake-claude.jsonl`.
//!
//! `eof = LeftToRuntime`: the Claude parser has no `end()`, so it ends no
//! turn when the output stops mid-turn (the ACP parser does). Whether that
//! is the parser's job or the runtime's is open (Plan 6B); until it is
//! decided, the suite checks that the parser leaves the turn to the runtime.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_claude::{AgentKeys, ClaudeBackend, Parser};
use h7_backend_contract::{Backend, Lines, backend_contract_suite};

/// The suite over one parser stack, with every Claude fixture.
macro_rules! claude_suite {
    ($suite:ident, make = $make:expr, oversize = $oversize:expr $(,)?) => {
        backend_contract_suite!(
            $suite,
            make = $make,
            fixtures = [
                (
                    "approval_allow.jsonl",
                    include_bytes!("../fixtures/approval_allow.jsonl")
                ),
                (
                    "approval_always.jsonl",
                    include_bytes!("../fixtures/approval_always.jsonl")
                ),
                (
                    "approval_deny.jsonl",
                    include_bytes!("../fixtures/approval_deny.jsonl")
                ),
                (
                    "approval_h7_tools.jsonl",
                    include_bytes!("../fixtures/approval_h7_tools.jsonl")
                ),
                (
                    "approval_parallel.jsonl",
                    include_bytes!("../fixtures/approval_parallel.jsonl")
                ),
                (
                    "ask_user_question.jsonl",
                    include_bytes!("../fixtures/ask_user_question.jsonl")
                ),
                ("compact.jsonl", include_bytes!("../fixtures/compact.jsonl")),
                (
                    "control_responses.jsonl",
                    include_bytes!("../fixtures/control_responses.jsonl")
                ),
                (
                    "goal_met.jsonl",
                    include_bytes!("../fixtures/goal_met.jsonl")
                ),
                (
                    "goal_unmet.jsonl",
                    include_bytes!("../fixtures/goal_unmet.jsonl")
                ),
                (
                    "initialize_catalog.jsonl",
                    include_bytes!("../fixtures/initialize_catalog.jsonl")
                ),
                (
                    "initialize_only_default.jsonl",
                    include_bytes!("../fixtures/initialize_only_default.jsonl")
                ),
                (
                    "limit_rejected.jsonl",
                    include_bytes!("../fixtures/limit_rejected.jsonl")
                ),
                (
                    "partial_thinking_tool.jsonl",
                    include_bytes!("../fixtures/partial_thinking_tool.jsonl")
                ),
                ("resume.jsonl", include_bytes!("../fixtures/resume.jsonl")),
                (
                    "slash_command.jsonl",
                    include_bytes!("../fixtures/slash_command.jsonl")
                ),
                ("steer.jsonl", include_bytes!("../fixtures/steer.jsonl")),
                (
                    "steer_stop.jsonl",
                    include_bytes!("../fixtures/steer_stop.jsonl")
                ),
                (
                    "subagents.jsonl",
                    include_bytes!("../fixtures/subagents.jsonl")
                ),
                (
                    "subagents_background.jsonl",
                    include_bytes!("../fixtures/subagents_background.jsonl")
                ),
                (
                    "subagents_forked_skill.jsonl",
                    include_bytes!("../fixtures/subagents_forked_skill.jsonl")
                ),
                (
                    "subagents_keyed.jsonl",
                    include_bytes!("../fixtures/subagents_keyed.jsonl")
                ),
                (
                    "subagents_nested.jsonl",
                    include_bytes!("../fixtures/subagents_nested.jsonl")
                ),
                (
                    "subagents_progress.jsonl",
                    include_bytes!("../fixtures/subagents_progress.jsonl")
                ),
                ("text.jsonl", include_bytes!("../fixtures/text.jsonl")),
                ("tool.jsonl", include_bytes!("../fixtures/tool.jsonl")),
                (
                    "workflow.jsonl",
                    include_bytes!("../fixtures/workflow.jsonl")
                ),
                (
                    "fake-claude/approval",
                    include_bytes!(
                        "../../../../../devtools/fake-claude/scenarios/approval/fake-claude.jsonl"
                    )
                ),
                (
                    "fake-claude/long",
                    include_bytes!(
                        "../../../../../devtools/fake-claude/scenarios/long/fake-claude.jsonl"
                    )
                ),
                (
                    "fake-claude/subagents",
                    include_bytes!(
                        "../../../../../devtools/fake-claude/scenarios/subagents/fake-claude.jsonl"
                    )
                ),
                (
                    "fake-claude/tools",
                    include_bytes!(
                        "../../../../../devtools/fake-claude/scenarios/tools/fake-claude.jsonl"
                    )
                ),
            ],
            eof = Eof::LeftToRuntime,
            oversize = $oversize,
        );
    };
}

claude_suite!(
    claude_contract,
    make = |options: &ParserOptions| -> Box<dyn StreamParser> {
        ClaudeBackend::new().unwrap().parser(options).unwrap()
    },
    oversize = |options: &ParserOptions, max: usize| -> Box<dyn StreamParser> {
        Box::new(Lines::with_max(Parser::with_options(options), max))
    },
);

claude_suite!(
    claude_keyed_contract,
    make = |options: &ParserOptions| -> Box<dyn StreamParser> {
        Box::new(Lines::new(AgentKeys::new(Parser::with_options(options))))
    },
    oversize = |options: &ParserOptions, max: usize| -> Box<dyn StreamParser> {
        Box::new(Lines::with_max(
            AgentKeys::new(Parser::with_options(options)),
            max,
        ))
    },
);
