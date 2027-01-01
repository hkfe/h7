# Clipboard

Copies text to your clipboard

Done by the window, so it works over SSH (OSC 52).

| | |
|---|---|
| Version | 2.0.0 |
| Set | capability |
| Stability | stable |
| Sensitivity | basic: listed together |

## Scopes

| Scope | What it lets a plugin do | Implies | Notes |
|---|---|---|---|
| `read` | Reads your clipboard when you press one of its keys or run one of its commands |  |  |

## Clipboard

### `Clipboard:Copy`

```luau
function Copy(self, text: string, win: Window?): Future<boolean>
```

Copy in this window (default: the focused one). false if it cannot. Fails with h7/bad_argument for text over 1 MiB; a win that is not a Window or nil raises h7/bad_argument.

Since 2.0.

### `Clipboard:Read`

```luau
function Read(self, win: Window): Future<string?>
```

Only during a key or command the user invoked: call it inside a CommandSpec or MapSpec Run, for inv.Window, before that Run returns. A Run cannot Await (h7/not_async) and a Tasks:Spawn runs after it, so take the text with Then: `Clipboard:Read(inv.Window):Then(function(text) ... end)`. Anywhere else (IdleSpec.Run, CommandSpec.Complete, a timer, a signal, a task, another window) it reads nothing and the Future gives nil. A win that is not a Window raises h7/bad_argument.

Since 2.0. Needs `read`.
