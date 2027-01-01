---
title: Agent presets and model lists
order: 10
description: Add an ACP agent or models to the backend list with data files, no code.
---

A plugin can add agents and models to H7's backend list with plain TOML files. H7 reads them with the same parsers it uses for its own backends, so a plugin runs no code to add one.

- `backends/<id>.toml` is a preset: an ACP agent H7 runs as a backend.
- `models/<backend>.toml` is a model list: models added to a backend's list.

Both folders hold only `.toml` files. `h7 plugin check` refuses a Luau file there: a backend is data, never code.

## Presets

A preset is a `backend.toml` for an agent that speaks the Agent Client Protocol over stdio. Name the file after its id. Its `[install]` names the program and the arguments that start its ACP mode:

```toml
[backend]
id = "kiro"
name = "Kiro"
kind = "cli"
protocol = "acp"

[capabilities]
images = true
text_deltas = true
mode_live = true
model_live = true

[install]
program = "kiro-cli"
args = ["acp"]
hint = "Install Kiro from its website"

# How a thread's history reaches the agent when a thread moves here.
[seed]
reserve_tokens = 12000
```

A preset must be `kind = "cli"` and `protocol = "acp"`, must name its program, and has no `[settings]`: the person can pick it as it comes. It leaves out `version_args`: H7 checks the version with `--version` before each start, and the person agreed only to the program and its arguments. For the same reason it has no `[accounts]`. Its id may not be one H7 ships or an earlier plugin's; a taken id is left out.

A preset runs a program on the person's machine, so it needs the scope `backends:preset`:

```toml
[services]
backends = { version = "^1.1", scopes = ["preset"], why = "adds the Kiro agent" }
```

The scope is sensitive, so the person is asked at install. The question names each preset's program and arguments, and the trust card says it runs outside the sandbox. The lock keeps a hash of them, and an update that changes either asks again; until the person says yes the preset does not run. Taking back what a plugin was agreed to also stops its presets.

Each preset is an experimental backend, as any ACP agent is: the person turns it on with `enabled = true` under `[backends.<id>]` in `config.toml`. The backend list shows it with `source = "plugin:<name>"`.

## Model lists

A model list adds models to a backend, yours or one H7 ships. Name the file after the backend's id. Each entry is a `backend.toml` `[[models]]` entry:

```toml
[[models]]
id = "kiro-large"
name = "Kiro large"
description = "The larger model"
context = 300000
max_output = 32000
```

A model the backend lists already keeps the backend's entry. A list never marks a default model, and a list whose effort the backend does not take is left out. The backend list shows each model a list adds with `source = "plugin:<name>"`.

A model list changes nothing the agent runs, so it needs no consent. It needs only the basic scope of the `backends` service, so declare the service:

```toml
[services]
backends = { version = "^1.1" }
```

H7 reads presets and model lists when the server starts: restart it after an install or update.
