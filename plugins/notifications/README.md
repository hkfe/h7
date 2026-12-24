# notifications

OS notifications when a thread needs you, when it finishes a long turn
while you are not looking at it, when it fails, and when a usage limit
comes near or resets.

- **Needs you:** an approval or a question that still waits after
  `needs_you_after_s`, unless a window showed it and someone looks at
  that window now. Always sent, even within the 10 s gap.
- **Finished:** a turn longer than `finished_after_s`, while no window
  shows the thread to you ("looking": a window is on it, it has the
  focus and had a key or click in the last two minutes).
- **Failed or stopped:** a turn that ended with an error, or the agent
  stopping in the middle of a turn. A turn you stopped is not one.
- **Usage limits:** at 95% of the 5-hour or the weekly limit, and when a
  limit resets.

Notes about one thread come at most one every 10 seconds. A note names
the thread by the name you gave it, else its folder, and says what
happened ("Allow Bash?"), never what was typed or written, unless
`previews` is on. Where the OS supports it, a click opens the thread.

## Settings

`[plugins.notifications]` in `config.toml`, or `/plugins`:

- `needs_you` (default true) and `needs_you_after_s` (default 15; 0 sends
  at once).
- `finished` (default true) and `finished_after_s` (default 30).
- `errors` (default true): failed turns and stopped agents.
- `limits` (default true): usage limit notes.
- `quiet_hours` (default none): `"22:00-08:00"`, local time; nothing is
  sent between.
- `when_looking` (default false): also finished and failed turns of a
  thread you look at.
- `previews` (default false): the chat's title, the command, the question
  and the reply's first line in the note.
