## Summary

<!-- What this PR does and why, in a few sentences. Keep PRs small: one change per PR. -->

## User-visible changes

<!-- What a user of h7 notices: commands, keys, output, config. "None" is a fine answer. -->

## Surfaces

<!-- Client parity: one line per client, with the state of this change in that client:
`supported`, `no: <reason>`, `gap: <reason>`, or `n/a` (the change touches nothing a client shows).
One line for each clients/<name>/parity.toml; add a line when you add a client. desktop: n/a until clients/desktop is on core-0.6.
If this PR adds or removes a state node, call, remote or action, run `python tools/client_parity.py fix`
and set the marks in clients/<name>/parity.toml. CI checks that file against the schema (see clients/PARITY.md).
Clients must not hard-code choice lists such as efforts, models, modes or commands (tools/choice_lint.py). -->

- tui:
- desktop:

## Changelog

<!-- One bullet per line the CHANGELOG should get, written for users. Empty: the title is used.
"None" leaves this PR out. The type: label picks the section (feature: Added, fix: Fixed, ...). -->

## UI preview

<!-- For PRs that change a client (clients/): the screen before and after, as text or images. -->

## Tests

<!-- What covers this change, and what you ran (the checks you ran).
Rows of the parity ledger (qa/parity, the old v1 plugin behaviour ledger, not client parity) this PR covers, one line each: Parity: P-GIT-01, P-GIT-02 -->

## Follow-ups

<!-- Anything left for a later PR. -->

<!-- Made by a coding agent? Its commits and this description end with this line, after a blank line and outside this comment (AGENTS.md):
Co-authored-by: h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>
-->
