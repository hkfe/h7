# Windows

Sees which H7 windows are open and what they show

The clients attached to this server, one Window per TUI window (or
other client view). UI surfaces render once per window.

| | |
|---|---|
| Version | 2.0.0 |
| Set | extra |
| Stability | stable |
| Sensitivity | basic: listed together |

## Scopes

| Scope | What it lets a plugin do | Implies | Notes |
|---|---|---|---|
| `drive` | Switches a window to another thread, opens a subagent or puts text in its input |  |  |

## Window

One window.

Since 2.0.

### `Window.Id`

```luau
Id: number
```

Stable for the window's life; never reused while the server runs.

Since 2.0.

### `Window.Client`

```luau
Client: ClientInfo
```

Since 2.0.

### `Window.Size`

```luau
Size: ReadValue<Size>
```

As the client reports it: 0 by 0 until it does.

Since 2.0.

### `Window.Session`

```luau
Session: ReadValue<Session?>
```

The thread it shows, or nil on the home screen.

Since 2.0.

### `Window.Focused`

```luau
Focused: ReadValue<boolean>
```

False when the terminal reported it lost focus. True while the window is open until the client reports focus, and always in a terminal that does not report focus.

Since 2.0.

### `Window.IdleMs`

```luau
IdleMs: ReadValue<number>
```

Milliseconds since the last key or click. The client reports input at most every few seconds, so while the user types this may lag by that much. 0 until the client reports input, so a window counts as watched.

Since 2.0.

### `Window.Open`

```luau
Open: ReadValue<boolean>
```

False once the window closed: handles to it then do nothing.

Since 2.0.

### `Window:OpenSession`

```luau
function OpenSession(self, session: Session): ()
```

Show another thread.

Since 2.0. Needs `drive`.

### `Window:OpenAgent`

```luau
function OpenAgent(self, session: Session, agentId: string, opts: {Back: string?}?): ()
```

Open a subagent's transcript; Esc there runs `back` (an Input action id) or returns to the chat.

Since 2.0. Needs `drive`.

### `Window:Compose`

```luau
function Compose(self, text: string): ()
```

Put text in the window's input, ready to edit and send.

Since 2.0. Needs `drive`.

### `Window:NewChat`

```luau
function NewChat(self, cwd: string?): ()
```

Start a new chat in the folder of the thread the window shows, or in cwd. cwd must be the folder of an open thread (compared as Fs compares paths, see Fs.d.luau), so a plugin cannot widen its own $workspace; any other folder, a subfolder too, fails with h7/unavailable. Without cwd, a window on the home screen (no thread) fails with h7/unavailable too.

Since 2.0. Needs `drive`.

### `Window:Resume`

```luau
function Resume(self): ()
```

Open the chat picker.

Since 2.0. Needs `drive`.

### `Window:SwitchBackend`

```luau
function SwitchBackend(self, session: Session, backend: string, opts: {Name: string?}?): ()
```

Carry on in session's folder with another coding agent: start a new, empty thread there on backend (an id from Backends.All) and show it. Nothing of the chat is carried over. Its permission mode (plan mode too) is session's when both backends name modes as Claude Code does, unless approvals are off; else the backend's default. opts.Name names the new thread. session is left as it was: a running turn finishes in the background. Fails with h7/unavailable, saying why, for a backend that is unknown, turned off or cannot start; no thread is added then.

Since 2.0. Needs `drive`.

## Windows

### `Windows.All`

```luau
All: ReadValue<{Window}>
```

Every open window.

Since 2.0.

### `Windows.Focused`

```luau
Focused: ReadValue<Window?>
```

The window that last had a key or click, a focused one before one whose terminal lost the focus; with no input reported yet, the window that connected last. nil with no window open.

Since 2.0.

### `Windows.Opened`

```luau
Opened: Signal<Window>
```

A signal. Since 2.0.

### `Windows.Closed`

```luau
Closed: Signal<Window>
```

A signal. Since 2.0.

### `Windows:Get`

```luau
function Get(self, id: number): Window?
```

Since 2.0.

### `Windows:Showing`

```luau
function Showing(self, session: Session): {Window}
```

Windows showing the thread.

Since 2.0.

## Types

### `Size`

```luau
export type Size = { Columns: number, Rows: number }
```

Since 2.0.

### `ClientInfo`

```luau
export type ClientInfo = {
	Kind: "tui" | "remote" | "other",
	Name: string,
	Version: string,
	--- The terminal or host, when the client knows it ("wezterm", "ssh").
	Host: string?,
}
```

What a client says it is.

Since 2.0.
