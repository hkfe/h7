-- Luau definitions of h7.process (Task 8). Format: type declarations above the next line, members of
-- the global h7 table below it, one per line as `dotted.path: Type`. See the M10 plan, "Shared contracts".
type ProcessOutputInfo = { stream: "stdout" | "stderr", partial: boolean }
type ProcessExit = { code: number?, killed: boolean }
type ProcessSpec = {
    cmd: string,
    args: { string }?,
    cwd: string?,
    env: { [string]: string }?,
    mode: ("lines" | "raw")?,
    stdout: ((data: string, info: ProcessOutputInfo) -> ())?,
    stderr: ((data: string, info: ProcessOutputInfo) -> ())?,
    exit: ((result: ProcessExit) -> ())?,
}
type ProcessHandle = {
    id: number,
    pid: number?,
    write: (self: ProcessHandle, data: string) -> (),
    close_stdin: (self: ProcessHandle) -> (),
    kill: (self: ProcessHandle) -> (),
    wait: (self: ProcessHandle) -> ProcessExit,
    running: (self: ProcessHandle) -> boolean,
}
--- members
process.spawn: (spec: ProcessSpec) -> ProcessHandle
