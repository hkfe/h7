## Summary

<!-- What this PR does and why, in a few sentences. Keep PRs small: one change per PR. -->

## User-visible changes

<!-- What a user of h7 notices: commands, keys, output, config. "None" is a fine answer. -->

## Surfaces

<!-- Client parity: one line per client, with the state of this change in that client:
`supported`, `no: <reason>`, `gap: <reason>`, or `n/a` (the change touches nothing a client shows).
One line for each clients/<name>/parity.toml; add a line when you add a client. desktop: n/a until clients/desktop is on core-0.6.
If this PR adds or removes a state node, call, remote or action, run `python devtools/qa/parity/client_parity.py fix`
and set the marks in clients/<name>/parity.toml. CI checks that file against the schema (see clients/PARITY.md).
Clients must not hard-code choice lists such as efforts, models, modes or commands (devtools/qa/parity/choice_lint.py). -->

- tui:
- desktop:

## Changelog

<!-- The CHANGELOG entry, for users: one bold line ending with a period, then one or two short
sentences on what they get. Plain English, no task ids. Optional lines after it:
  Technical: one line for plugin or client authors (new calls, schema or config changes).
  Upgrading: one line of upgrade steps, for a breaking change.
  Group: <key>  (several PRs of one day with the same key become one entry; the first one's text wins)
Write "none" for internal PRs (CI, chores, refactors, tests). type:ci, type:chore and changelog:skip
get no entry anyway. The release adds the merge day and "Done by:" from the PR author itself.
Example:
**Plugins show their health.** The manager lists each plugin's problems and what to do about them.
Technical: new `plugin.health()` call.
-->

## UI preview

<!-- For PRs that change a client (clients/): the screen before and after, as text or images. -->

## Tests

<!-- What covers this change, and what you ran (the checks you ran). -->

## Follow-ups

<!-- Anything left for a later PR. -->

<!-- Made by a coding agent? Its commits and this description end with this line, after a blank line and outside this comment (AGENTS.md):
Co-authored-by: h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>
-->
