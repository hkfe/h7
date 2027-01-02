---
title: Privacy
order: 7
description: What H7 can send, only after you say yes or turn it on, and how to stop it.
---

## What H7 sends

H7 sends nothing about you or your work, with two exceptions that you
choose: an anonymous count of the tokens H7 processes, which feeds the
"tokens processed using H7" figure on h7.adam.lol, and, only if you turn
them on, [plugin error reports](#plugin-error-reports) for plugin authors.

The `telemetry` plugin, a default plugin, sends it. Its setting **Share an
anonymous token count** (`share_tokens`) is on when H7 is installed, but
nothing is sent until you answer yes to this question:

> Share an anonymous count of tokens H7 processes? Only a random install
> id, the token count and the H7 version are sent. Nothing about your work.

H7 asks it the first time it has used tokens.

| Your answer | What happens |
| --- | --- |
| Yes | Once an hour, H7 sends the tokens processed since the last send. Tokens from before your yes are never sent. |
| No | Nothing is sent, and H7 does not ask again unless you turn the setting off and then on. |
| No answer | Nothing is sent. H7 asks again at most once a day. |

You can also answer with `/telemetry yes` or `/telemetry no`.
`/telemetry` says what it does now.

## Exactly what one send holds

One HTTPS `POST` to `https://h7.adam.lol/api/tokens`, with this JSON body
and nothing else:

```json
{"schema":1,"install_id":"3f9c0a...e1","tokens":1234,"version":"0.6.0"}
```

| Field | What it is |
| --- | --- |
| `schema` | The format of this message, `1`. |
| `install_id` | 32 random hex digits that H7 makes when you say yes. It is not made from your name, your machine, your folders or the time. |
| `tokens` | The input and output tokens H7's threads used since the last send, as one number. At most 1,000,000,000 per send; anything over that is dropped, never sent later. |
| `version` | Your H7 version, such as `0.6.0`. |

It never holds prompts, replies, file names, paths, repository names,
models, agents, backends or settings. The token count comes from H7's own
usage index, which only adds numbers up.

When a send fails, H7 keeps the count and tries again after 5 minutes,
then 10, 20 and so on, up to once a day. Nothing waits on it: your threads
never slow down for it.

## What the counter keeps

The counter at h7.adam.lol keeps one running count of the tokens installs
sent and the time it last changed. It does not store install ids: it keeps
a one-way hash of the id for about ten minutes, only to refuse sends that
come too often, and then forgets it. It does not log IP addresses.

## The number on the website

The count starts from 1,284,553,902 tokens, a starting figure the H7
project set. Everything after it is counted from installs that said Yes. `GET
https://h7.adam.lol/api/tokens` shows the parts:
`{"total": ..., "counted": ..., "baseline": ..., "updated_at": ...}`, where
`total` is `baseline` plus `counted`.

## Turn it off

Open `/plugin settings telemetry` and turn off **Share an anonymous token
count**, or put this in `~/.h7/plugins/telemetry/settings.toml`:

```toml
share_tokens = false
```

Off stops every send at once and forgets the install id, your answer and
the count. You can also remove the plugin with `h7 plugin remove telemetry`; a
removed default plugin stays removed.

## Plugin error reports

Plugin authors can see how their plugins fail, if you let them. The
`telemetry` plugin's setting **Share plugin error reports**
(`plugin_reports`) is **off** when H7 is installed, and nothing is counted
or sent while it is off. It is separate from the token count: either can
be on without the other.

When you turn it on, H7 counts what plugins installed from the registry do
wrong. A day later, then once a day, the `telemetry` plugin reads that
count and sends it.
The first time, H7 asks you to let the plugin read it; a no stops it until
you turn the setting off and on.

Only plugins installed from the registry and listed in its signed index
are ever in a report. Plugins you load from a folder (`h7 plugin dev`),
forks, plugins the agent wrote, and plugins installed from a path or a
private source never are.

### Exactly what one report holds

One HTTPS `POST` a day to `https://h7.adam.lol/api/plugin-reports`, with
this JSON body and nothing else:

```json
{
  "schema": 1,
  "install_id": "7b21...9c",
  "h7": "0.6.0",
  "os": "linux",
  "plugins": [
    {
      "name": "git",
      "version": "1.2.0",
      "errors": { "author": { "git/push_failed": 2 }, "h7": { "h7/actor_cold": 1 } },
      "frames": [{ "at": "src/init.luau:12", "fn": "push", "count": 2 }],
      "refusals": { "exec:run": 1 },
      "health": { "runs": 24, "errors": 1 },
      "hooks": { "tool.check": { "faults": 1, "timeouts": 0 } }
    }
  ]
}
```

| Field | What it is |
| --- | --- |
| `schema` | The format of this message, `1`. |
| `install_id` | 32 random hex digits the plugin makes when you turn reports on. It is not the token count's id, and it is not made from your name, your machine, your folders or the time. |
| `h7` | Your H7 version. |
| `os` | `linux`, `macos` or `windows`. |
| `plugins` | One entry per registry plugin version that had something to report since the last report. |
| `name`, `version` | The plugin and its version, as the registry lists them. |
| `errors.author` | How many errors the plugin raised, by error code, for codes that are the plugin author's to fix (class `plugin`). A run past its time budget counts as `h7/plugin_overrun`, running out of memory as `h7/plugin_error`. |
| `errors.h7` | The same for codes that are H7's to fix (class `h7`). H7 failing inside the plugin counts as `h7/internal`. Codes of any other class (your network, your settings, your input) are not sent. |
| `frames` | Where the errors in `errors.author` and `errors.h7` came from: one of the plugin's own files and a line (`src/init.luau:12`), the function's name (`?` when there is none) and a count. Never a path outside the plugin, and never where an error of another class came from. |
| `refusals` | How many calls H7 refused the plugin, by the scope the call needed (`exec:run`). A host or a program the call named counts as `net:hosts` or `exec:programs`, never by name. |
| `health` | How often the plugin's `health()` ran, and how many runs gave an error or took too long. |
| `hooks` | How often the plugin's hook failed or took too long, by hook point (`tool.check`). |

It never holds message text, prompts, replies, file contents, paths
outside the plugin, setting values, thread ids, models or backends. H7
runs the plugin log's redactor over each error first, then keeps only
strings that are an error code, a plugin name or version, a tool, a hook
point, a file of the plugin and a line or a function name, and drops
everything else.

When a send fails, the plugin keeps that report and tries again after 5
minutes, then 10, 20 and so on, up to once a day. The plugin keeps the
time the next report is due, and a report it has not sent yet, in its own
storage, so a restart does not put a report off. H7 keeps its counts in
memory until the plugin reads them, so a restart loses the counts since
the last report.

### What the collector keeps

The collector at h7.adam.lol adds each report to daily totals per plugin
and version, kept for 90 days, and shows them on the plugin's health page
(`h7.adam.lol/plugins/<name>/health`). It accepts one report per install
id a day: for that it keeps a one-way hash of the id for 24 hours, in a
key that then expires, and never in the totals. It does not store install
ids, IP addresses or user agents. It drops any plugin the registry's
signed index does not list.

### Turn plugin reports off

Open `/plugin settings telemetry` and turn off **Share plugin error
reports**, or put this in `~/.h7/plugins/telemetry/settings.toml`:

```toml
plugin_reports = false
```

Off stops every report at once, forgets the report id, the due time and
anything unsent, and H7 drops its counts.

## Get a new install id

Turn the setting off, then on again. H7 forgets the old id, asks you
again, and a yes makes a new random id. Counts sent with the old id cannot
be linked to the new one.
