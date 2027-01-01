# discord

What you do in H7, on your Discord profile (Rich Presence). It is off
until you install it.

```
Coding with Claude            (or "Working on <name · folder>")
Running Bash · 2 agents       ("Waiting for you", "Working")
00:42 elapsed                 (since that state began)
```

One card for the whole machine, from every thread H7 holds: the one
waiting for you, else a working one. "2 agents" are the other threads at
work. The card goes away when nothing works or waits.

It hears each entry the threads write and reads the ones that change the
card (the Threads service). The card goes to Discord through the
Activity service at most once every 4 s (the latest), and is cleared when
the plugin stops. When Discord cannot take it (not running, or a setup
problem), the plugin's log says why, and the next change tries again.

## Settings

`/plugins`, or `<home>/plugins/discord/settings.toml`. The privacy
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
