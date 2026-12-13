# Plugins

A plugin is Luau code that runs inside the H7 server. Plugins can watch and
change the events of sessions, add slash commands, add tools the agent can
call and add segments to the status line. They work the same with every
backend.

**H7 ships no plugins and installs none.** A fresh home has no `plugins/`
directory and H7 never writes one. Every plugin on your machine is one you
wrote, copied or installed. First-party plugins (`tests`, `git`, `memory`,
...) are optional installs from the default registry (`h7 registry update`,
then `h7 plugin install <name>`, or `/plugins` in the window); their sources live in the repository's
`h7-plugins/plugins-source/`.
A plugin runs inside the server, so only use code you trust.

## In this chapter

- [Writing a plugin](writing.md): where plugins live, the four calls, budgets
  and faults, managing plugins.
- [plugin.toml and permissions](manifest.md): how a plugin declares what it
  may touch, and how you approve it.
- [API reference](api.md): every `h7.*` function and `ctx` field, organised
  by namespace, with the grant each one needs.
- [Plugin UI](ui.md): panels, overlays, toasts, bars, pickers and custom
  transcript items.
- [Programs, files, network and desktop](system.md): `h7.process`,
  `h7.fs.watch`, `h7.http`, `h7.os`.
- [Input hooks](input.md): rich completion, `@` mentions, the pre-send hook.
- [Libraries, calls and events](peers.md): plugins building on plugins.
- [Long work: tasks, reloads and jobs](jobs.md): the reload guard and
  durable jobs.
- [AgentTunnel for plugins](tunnel.md): `h7.tunnel`.
- [Developing and testing](dev.md): `h7 plugin dev`, `test`, `logs`,
  `types`.
- [Examples](examples.md): complete plugins to read and adapt. They are
  examples only; none of them ship with H7.

## What a plugin can do

| Call | Adds |
|---|---|
| `h7.on(event_type, fn)` | A hook that sees, changes or drops events before they are recorded. |
| `h7.command(name, fn)` | A slash command in the window. |
| `h7.tool(spec, fn)` | A tool the agent can call (always behind an approval). |
| `h7.status(fn)` | A segment in the status line. |
| `h7.setting(key, spec)` | A setting the user changes in `config.toml` or with `h7 config`. |
| `h7.key(key, command)` | A key binding in every window. |
| `h7.ui.*` | Panels, overlays, toasts, bars, pickers and custom transcript items (see [Plugin UI](ui.md)). |
| `h7.mention(name, spec)`, `h7.input.on_submit(fn)` | `@` mentions and a pre-send hook (see [Input hooks](input.md)). |
| `h7.export(name, fn)` | A function other plugins can call (see [Libraries, calls and events](peers.md)). |
| `h7.job.define(name, fn)` | A durable job (see [Long work](jobs.md)). |
| `h7.tunnel.on(fn)` | Messages to the plugin's AgentTunnel inbox (see [AgentTunnel for plugins](tunnel.md)). |

With permissions declared in `plugin.toml` and approved by you, a plugin can
also read, write and watch files, run programs, make HTTP requests to listed
hosts, show desktop notifications and use the clipboard, use a shared memory
store, look at or drive other sessions, talk to them over AgentTunnel, and
call other plugins. Without them it has **no file, process or network
access**. Timers, background tasks, durable jobs, context for the next turn
and model switching need no grant.

## The sandbox

Each plugin has its own thread and its own Luau state:

- no native code and no bytecode: source only;
- no `loadstring`, no coroutines of its own, read-only standard libraries;
- `require` resolves inside the plugin's own directory only;
- 64 MiB of Luau heap, a 2 s load budget, and a time budget per call;
- a plugin that keeps failing is stopped; it cannot take the server down.

See [Security model](../security.md) for what the sandbox does and does not
protect against.
