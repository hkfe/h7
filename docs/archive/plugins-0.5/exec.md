# Exec

Runs these programs on your computer: {programs}

Run a program plugin.toml lists, without a shell, in a thread's
environment (PATH, venv: spec R6, taken from the shell that opened the
thread, so two threads in one folder can differ). RunSpec.Session picks
the thread; see it for the default.

| | |
|---|---|
| Version | 2.0.0 |
| Set | capability |
| Stability | stable |
| Sensitivity | powerful: one line each, marked |

## Parameters

| Parameter | Lists | Required | Values | Notes |
|---|---|---|---|---|
| `programs` | programs | yes |  |  |

## Exec

### `Exec:Run`

```luau
function Run(self, spec: RunSpec): Future<RunResult>
```

Throws at once: h7/bad_argument for a spec that is not a table, no Program, a wrong Args, Env or Session; h7/exec_denied when the plugin declares no programs. The Future fails (no result) with h7/exec_denied (an undeclared Program, a refused Env variable), h7/exec_not_found, h7/exec_timeout, h7/bad_argument (a wrong Cwd or TimeoutMs, a bad Env name, a thread closed meanwhile) and h7/too_many (the plugin already has 8 runs going). A non-zero exit is a result, not an error.

Since 2.0. Needs `programs`.

### `Exec:Has`

```luau
function Has(self, program: string, session: Session?): boolean
```

Whether program is found on the PATH of session's environment, as Run would resolve it (for health checks). Default as RunSpec.Session: the invoking thread; with none, H7's own environment. False for an undeclared program, and for a session that is not an open thread.

Since 2.0.

## Types

### `RunSpec`

```luau
export type RunSpec = {
	--- A bare name, matched exactly against plugin.toml's list: 1-64
	--- characters from A-Z a-z 0-9 - _ ., not starting with '.', no path
	--- and no shell syntax; anything else fails with h7/exec_denied. It is
	--- found on the thread's PATH, absolute folders only. On Windows only
	--- <name>.exe is found (no PATHEXT: a .cmd or .bat would run through
	--- cmd.exe), and WindowsApps folders (Store stubs) are skipped. Not
	--- found gives h7/exec_not_found. This is v1 run::bare and run::find.
	Program: string,
	Args: { string }?,
	--- The thread whose environment the program runs in, and whose folder
	--- is the default Cwd. A handle is enough (Window.Session,
	--- Folder.Sessions, Invocation.Session): no sessions.read needed.
	--- Default: the invoking thread; with none (a timer, a background
	--- callback), H7's own environment, never one guessed from Cwd. A
	--- value that is not the Session of an open thread throws
	--- h7/bad_argument.
	Session: Session?,
	--- Default: Session's folder, else the H7 home. A relative one is from
	--- there. It never chooses the environment. Not a folder: h7/bad_argument.
	Cwd: string?,
	--- Written to stdin.
	Input: string?,
	--- Default 30000; more than 600000 is taken as 600000, and 0 or less
	--- is h7/bad_argument. Past it, the program and what it started are
	--- stopped: h7/exec_timeout.
	TimeoutMs: number?,
	--- Extra variables for the child. Program is resolved against the
	--- thread's environment before Env is applied, so Env cannot change
	--- which program runs. PATH, PATHEXT and loader variables (LD_*,
	--- DYLD_*) are refused with h7/exec_denied. Names are compared ignoring
	--- case on Windows, where variables are case-insensitive, so Path and
	--- pathext are refused there too. A name that is empty or holds = gives
	--- h7/bad_argument. Secrets cannot be passed.
	Env: { [string]: string }?,
}
```

Since 2.0.

### `RunResult`

```luau
export type RunResult = {
	Code: number,
	--- At most 1 MiB each; Truncated says if more was cut.
	Stdout: string,
	Stderr: string,
	Truncated: boolean,
	DurationMs: number,
}
```

Since 2.0.
