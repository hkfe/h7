# H7 UI decisions (owner, 2026-12-14)

## Base
- Base design: Forge (`variants/base-forge`, was r3-01). The home screen is a half-block `h7.dev` wordmark with an ember gradient and a light sweep. The chat uses the Ember palette.
- Brand: `h7.dev`.
- Your messages: an orange (ember) band, not blue. Colours will be configurable by a themes plugin later, so all colours live in one palette.
- Look: like Claude Code and Codex, but simple. Terminal background, no painted app background.
- No tabs: one window is one chat; the terminal handles tabs.
- Screensaver: Game of Life (`variants/saver-life`, was r4-s1).

## Behaviour
- Tools collapse to one line the moment they finish.
- A batch folds into one summary line only when it has 3 or more tools.
- Running commands show a spinner, the elapsed time and the last 3 output lines.
- Failures collapse like everything else (one red line, can be opened).
- Edits show diffs inline up to about 8 lines; bigger ones show only `+N −M`.
- Thinking is one dim line that can be opened.
- Todo list (Claude's built-in TodoWrite): only `3/5 tasks` in the status line, with a key to open the list.
- Approval options are exactly Claude Code's: Yes / Yes, don't ask again this session / No, and tell it why.

## Still being voted on (component lab)
- Tool-line style, subagents, todo popup, thinking line, approval placement, questions, messages, `/` menu, status and spinner.

## Component votes (owner, 2026-12-14)
- Approvals: approval-1 (a box replaces the input).
- Questions: question-1 (a picker replaces the input), restyled to the same box as approval-1 so they match.
- Messages: msg-1.
- `/` menu: menu-2.
- Status and spinner: status-1, with status-2's orange fade animation on the composer added.
- Tool lines: tools-3 (result right-aligned, iteration 01 style).
- Thinking: thinking-2, which after thinking reads "thought for Ns about <very short topic>".
- Todos: todo-1 (popup), with the same scale and UX questions as subagents.
- Subagents: subagent-3 (status count plus panel) liked, subagent-2 (nested) also liked. Still open: how to manage about 15 subagents, and switching into a subagent to check on it.
- Open question: which of these features could be plugins.

## Subagents at scale (owner, 2026-12-16)
- Default view: agents-1 (status-line count with states; nothing in the chat).
- Panel: apanel-3 (full-screen htop-style dashboard, Esc back).
- Switching in: aswitch-1 (full-screen transcript, read-only while it runs, header shows which agent; `[` `]` step between agents; Esc back).
- Needs you: aneed-1 (its approval/question box pops up in the main chat, labelled with the agent).
- Todos at scale: tasks-1 (todo-1 popup as a grouped tree: main plan plus each agent's todos).

## Core vs bundled plugins (owner, 2026-12-16)
- Bundled plugins (on by default, replaceable or removable): the screensaver, themes (the Ember palette), the status segments (model, context %, cost, `3/5 tasks`, agent count), the agents dashboard and todo popup, and the thinking summary.
- The thinking summary has a setting: `visible` (default, free; uses the start of visible thinking text, otherwise only the duration), `model` (a small model call for a 3–5 word topic), or `off`.
- Core: displaying tools, the approval and question boxes, the `/` menu, the input and the composer, switching into subagents, and the plugin UI API these plugins need.
