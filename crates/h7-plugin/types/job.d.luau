-- Luau definitions of h7.job (v1 core T18). Format: type declarations above the next line, members of
-- the global h7 table below it, one per line as `dotted.path: Type`.
type JobStatus = "running" | "done" | "failed" | "cancelled"
type Job = {
    id: string,
    name: string,
    key: string?,
    state: any,
    resumed: boolean,
    -- Both raise { code = "cancelled" } once a cancel was asked: let it through, do not pcall it away.
    checkpoint: (self: Job, state: any) -> (),
    progress: (self: Job, text: string) -> (),
}
type JobSummary = { id: string, name: string, key: string?, status: JobStatus, progress: string, started_at: number, resumes: number }
type JobDetail = { id: string, name: string, key: string?, status: JobStatus, progress: string, started_at: number, resumes: number, result: any, error: string? }
--- members
job.define: (name: string, fn: (job: Job, args: any) -> any) -> ()
job.start: (name: string, args: any, opts: { key: string? }?) -> string
job.list: () -> { JobSummary }
job.get: (id: string) -> JobDetail?
job.cancel: (id: string) -> ()
job.wait: (id: string, opts: { timeout: number? }?) -> any
