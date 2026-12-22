--!strict
-- Exec: run a program plugin.toml lists, without a shell, in a thread's
-- environment (PATH, venv: spec R6, taken from the shell that opened the
-- thread, so two threads in one folder can differ). RunSpec.Session picks
-- the thread; see it for the default.

--- @since 2.0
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
	--- callback), H7's own environment, never one guessed from Cwd.
	Session: Session?,
	--- Default: Session's folder, else the H7 home.
	Cwd: string?,
	--- Written to stdin.
	Input: string?,
	--- Default 30000; at most 600000.
	TimeoutMs: number?,
	--- Extra variables for the child. Program is resolved against the
	--- thread's environment before Env is applied, so Env cannot change
	--- which program runs. PATH, PATHEXT and loader variables (LD_*,
	--- DYLD_*) are refused with h7/exec_denied. Names are compared ignoring
	--- case on Windows, where variables are case-insensitive, so Path and
	--- pathext are refused there too. Secrets cannot be passed.
	Env: { [string]: string }?,
}

--- @since 2.0
export type RunResult = {
	Code: number,
	--- At most 1 MiB each; Truncated says if more was cut.
	Stdout: string,
	Stderr: string,
	Truncated: boolean,
	DurationMs: number,
}

declare extern type Exec with
	--- Fails (no result) with h7/exec_denied, h7/exec_not_found, h7/exec_timeout.
	--- A non-zero exit is a result, not an error.
	--- @scope programs
	--- @since 2.0
	function Run(self, spec: RunSpec): Future<RunResult>
	--- Whether program is found on the PATH of session's environment, as
	--- Run would resolve it (for health checks). Default as RunSpec.Session:
	--- the invoking thread; with none, H7's own environment.
	--- @since 2.0
	function Has(self, program: string, session: Session?): boolean
end
