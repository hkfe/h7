# notify

Lets you leave the terminal. A desktop notification when a turn that took a
while ends, when an approval waits for you, or when a session fails, the same
for Claude and Codex.

```
h7 registry update
h7 plugin install notify
```

## What it does

- **A long turn ends.** When a turn that took `min_turn_secs` (20 by
  default) or more ends: `h7: done in 2m 14s · 1a2b3c4d`, with the first line
  of the agent's answer.
- **An approval waits.** When an approval is still unanswered after
  `approval_wait_secs` (8 by default): `h7: approval waiting · 1a2b3c4d`, with
  the tool and its command, file or URL. Answer it within that time and
  nothing is shown.
- **Something fails.** A failed turn or a backend error, once.

Nothing is shown while a window that has your focus shows the session: you
see it there already. A window has your focus when the terminal says so or,
in a terminal that does not report focus, for 30 seconds after you type or
click in it. Set `when_focused` to be notified anyway. On an h7 older than
the window-focus API the plugin falls back to time alone: a short turn, or
an approval answered within seconds, means you were there.

Notifications go to the window you used last when it can show them;
otherwise the machine running the h7 server shows them, if it has a desktop
(not over SSH or headless). Windows uses a toast, macOS `osascript`, Linux
`notify-send`. h7 allows a plugin 3 notifications per 10 seconds and 30 an
hour.

## Commands

| Command | What it does |
|---|---|
| `/notify` | Show whether notifications are on and what triggers them. |
| `/notify test` | Send a test notification, or say why none can be shown. |
| `/notify mute [minutes]` | No notifications for a while (60 minutes by default). |
| `/notify unmute` | Notifications on again. |

## Settings

| Setting | Default | Meaning |
|---|---|---|
| `min_turn_secs` | `20` | Notify when a turn of at least this many seconds ends; `0` never. |
| `on_approval` | `true` | Notify when an approval waits. |
| `approval_wait_secs` | `8` | How long an approval waits before the notification. |
| `when_focused` | `false` | Notify even while a focused window shows the session. |
| `on_error` | `true` | Notify when a turn fails or the backend reports an error. |

`h7 config set plugins.notify.min_turn_secs 60`

## Permissions

| Permission | Why |
|---|---|
| `notify = true` | Desktop notifications. |

It reads nothing and runs nothing: it only listens to the session's events.

## Tests

`h7 plugin test h7-plugins/plugins-source/notify`. The test server has no
window that can show a notification, so the tests check the commands, the
explanation `/notify test` gives, and that turns, failures and approvals go
through untouched.

## Waiting for

- **Notification actions** (GAP-9): clicking the notification could switch a
  window to the session.
- **Quiet hours**: the plugin sandbox has no local clock yet; `/notify mute`
  covers it for now.
