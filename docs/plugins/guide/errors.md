---
title: Errors and classes
order: 9
description: What an error's class says, how a plugin reads it, and what a model sees when a tool fails.
---

Every error H7 or a plugin raises has a code and a class. The code says what happened (`h7/git_not_repo`, `github/rate_limited`). The class says what kind of failure it is, and so who acts on it and where it shows. Clients pick tone and place from the class, never from the code's text. [Error codes](../../errors.md) lists every code of H7 with its class; `h7 explain <code>` prints one.

## The classes

| Class | What it means | Who acts |
| --- | --- | --- |
| `input` | The request was wrong: a bad argument, an unknown name. | whoever sent it |
| `grant` | A grant, scope, consent or approval said no. It worked as meant. | the person, if they want to allow it |
| `config` | H7's settings or files are wrong. | the person, in settings |
| `setup` | The machine lacks something: a program, a key file. | the person |
| `network` | A link, a remote host or the network failed. | nobody; try again |
| `backend` | An agent CLI or model API failed. | the person, in the backend picker |
| `plugin` | A plugin's code or manifest is wrong. | the plugin's author |
| `state` | The target is missing, closed or changed since it was read. | the person, or a refresh |
| `limit` | A cap was hit: a budget, a size, a plan limit. | the person, or wait |
| `transient` | Busy, a timeout, a restart. | nobody; H7 or the caller retries |
| `h7` | A bug in H7. | the H7 team, through `h7 bug` |
| `info` | Not a failure: H7 says something happened. | nobody |

`retry` says whether the same request may work later: `no`, `yes`, or `auto` (H7 already retries; do not add your own).

## Reading the class in a plugin

An error a call hands your plugin is an `H7Error` table. It keeps `code`, `message`, `next` and `vars`, and `tostring(err)` gives `code: message`, as before. It also has `class`, `severity`, `fixer` and `retry`:

```luau-fragment
local _, err = Git:Fetch(folder):Await()
if err and err.class == "grant" then
	-- The person's rules said no. Do not retry and do not report it as a bug.
	return inv:Reply("fetching is not allowed here")
end
```

Match a class when you care about the kind of failure, and `h7:Is(err, code)` when you care about one code. Never match on the text of a code or a message.

Your own codes take a class in `plugin.toml` ([Manifest: Errors](../manifest.md#errors)). Pick the class by who must act. A failure you cannot explain is not `plugin`: `plugin` says your code is wrong, and the person is told to tell you.

## What a model sees

When a plugin tool fails, the model gets one line worded by class, not the `next` step written for people. It holds what failed, the code, and what to do. Plugin tools are not served to models yet; this is how their errors will read when they are.

| Class | The model is told |
| --- | --- |
| `input` | the call was not valid; change it before calling again |
| `grant` | the person's rules do not allow this; do not retry |
| `config`, `setup`, `plugin`, `h7` | tell the person |
| `network`, `limit`, `transient`, `backend` | try again later when `retry` is not `no`, else tell the person |
| `state` | check the target before acting |
| `info` | nothing more |

A code whose `show` is `title` or `log` gives the model its title, never the raw message.
