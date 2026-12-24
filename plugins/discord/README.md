# discord

What you do in H7, on your Discord profile (Rich Presence). It is off
until you install it.

```
Coding with Claude            (or "Working on <name · folder>")
Running Bash · 2 agents       ("Waiting for you", "Working", "Idle")
00:42 elapsed                 (since that state began)
```

One card for the whole machine, from every thread H7 holds: the one
waiting for you, else a working one, else the one a window shows. "2
agents" are the other threads at work. The card goes away when no window
is open and nothing works.

H7 connects to whichever Discord runs, sends at most one update every
4 s (the latest), retries quietly every 30 s while Discord is not
running, and clears the card when H7 exits. The plugin's log says when
Discord is not running, when the setup keeps it from connecting (no app
id, or one Discord refused), and when it connects.

## Settings

`[plugins.discord]` in `config.toml`, or `/plugins`. The privacy
settings:

- `show_title` (default false): the chat's name, given by you or by
  autotitle (names can be private). Never its first message.
- `show_folder` (default false): the chat's folder name.
- `show_action` (default false): the program or file's name ("Running
  cargo", "Edit lib.rs") instead of only the tool ("Running Bash"). Never
  arguments, URLs, searches or folders.
- `show_model` (default true): Opus, Sonnet or Haiku, in the logo's
  tooltip.
- `model_images` (default none): the models your own Discord app has art
  for ("opus", "sonnet", "haiku"), shown as the small image.
- `client_id`: your own Discord app's Application ID instead of h7.dev's.
