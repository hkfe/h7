# Plugins

A plugin is Luau code that runs inside the H7 server. Plugins can watch and
change the events of sessions, add slash commands, add tools the agent can
call and add segments to the status line. They work the same with every
backend.

**H7 ships no plugins and installs none.** A fresh home has no `plugins/`
directory and H7 never writes one. Every plugin on your machine is one you
wrote or chose to copy there. A plugin runs inside the server, so only use
code you trust.

## In this chapter

- [Writing a plugin](writing.md): where plugins live, the four calls, budgets
  and faults, managing plugins.
- [plugin.toml and permissions](manifest.md): how a plugin declares what it
  may touch. **Coming in v0.**
- [API reference](api.md): every `h7.*` function and `ctx` field, organised
  by namespace, with what is available now and what is coming.
- [Examples](examples.md): complete plugins to read and adapt. They are
  examples only; none of them ship with H7.

## What a plugin can do today

| Call | Adds |
|---|---|
| `h7.on(event_type, fn)` | A hook that sees, changes or drops events before they are recorded. |
| `h7.command(name, fn)` | A slash command in the window. |
| `h7.tool(spec, fn)` | A tool the agent can call (always behind an approval). |
| `h7.status(fn)` | A segment in the status line. |

In this version a plugin has **no file, process or network access**. The
next API, coming in v0, adds files, programs, a shared memory store, timers,
settings and a sessions API, each behind permissions the user grants.

## The sandbox

Each plugin has its own thread and its own Luau state:

- no native code and no bytecode: source only;
- no `loadstring`, no coroutines of its own, read-only standard libraries;
- `require` resolves inside the plugin's own directory only;
- 64 MiB of Luau heap, a 2 s load budget, and a time budget per call;
- a plugin that keeps failing is stopped; it cannot take the server down.

See [Security model](../security.md) for what the sandbox does and does not
protect against.
