--!strict
-- Exec: run a program plugin.toml lists, without a shell, with the thread's
-- environment (PATH, venv) when Cwd is a thread's folder.

--- @since 2.0
export type RunSpec = {
	Program: string,
	Args: { string }?,
	--- Default: the invoking thread's folder, else the H7 home.
	Cwd: string?,
	--- Written to stdin.
	Input: string?,
	--- Default 30000; at most 600000.
	TimeoutMs: number?,
	--- Extra variables for the child. Program is resolved against the
	--- thread's environment before Env is applied, so Env cannot change
	--- which program runs. PATH and loader variables (LD_*, DYLD_*) are
	--- refused with h7/exec_denied. Secrets cannot be passed.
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
	--- Whether the program is on PATH (for health checks).
	--- @since 2.0
	function Has(self, program: string): boolean
end
