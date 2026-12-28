---
title: Privacy
order: 7
description: The one thing H7 can send about you, only after you say yes, and how to stop it.
---

## What H7 sends

H7 sends nothing about you or your work, with one exception that you
choose: an anonymous count of the tokens H7 processes. It feeds the
"tokens processed using H7" figure on h7.adam.lol.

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

The figure starts from the size of H7's own code, which H7 helped write:
the text files of the `staging` and `core-0.6` branches on 28 Dec 2026,
at 4 bytes per token, 13,815,062 tokens (`tools/count_code_tokens.py`
measures it again). What installs send is added to it. `GET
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

## Get a new install id

Turn the setting off, then on again. H7 forgets the old id, asks you
again, and a yes makes a new random id. Counts sent with the old id cannot
be linked to the new one.
