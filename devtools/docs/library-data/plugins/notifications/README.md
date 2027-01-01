# notifications

OS notifications when a thread needs you, when it finishes a long turn,
when it fails, and when a usage limit comes near or resets.

- **Needs you:** an approval or a question that still waits after
  `needs_you_after_s`. Always sent, even within the 10 s gap.
- **Finished:** a turn longer than `finished_after_s`.
- **Failed or stopped:** a turn that ended with an error, or the agent
  stopping in the middle of a turn. A turn you stopped is not one.
- **Usage limits:** at 95% of the 5-hour or the weekly limit, and when a
  limit resets.

Notes about one thread come at most one every 10 seconds. A note names
the thread by the name you gave it, else its folder, and says what
happened ("Allow Bash?"), never what was typed or written, unless
`previews` is on.

It hears each entry the threads of this H7 write and reads the ones that
matter (the Threads service: `threads:read`). Subagents' own logs are
left out: their thread speaks for them.

## Settings

`/plugins`, or `<home>/plugins/notifications/settings.toml`:

- `needs_you` (default true) and `needs_you_after_s` (default 15; 0 sends
  at once).
- `finished` (default true) and `finished_after_s` (default 30).
- `errors` (default true): failed turns and stopped agents.
- `limits` (default true): usage limit notes.
- `quiet_hours` (default none): `"22:00-08:00"`, local time; nothing is
  sent between.
- `previews` (default false): the chat's title, the command, the question
  and the reply's first line in the note.
