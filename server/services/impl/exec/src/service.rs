//! The generated `Exec` service over the run engine.

use h7_services_api::errors::ExecError;
use h7_services_api::exec::{self, ExecService};
use h7_services_api::pb::exec as x;
use h7_services_api::rt;
use h7_services_host::{CallCtx, Hosted, bad_argument, internal};
use h7_warden::{PathAccess, Paths};
use prost::Message;

use crate::spawn::{Failure, Job, spawn_run};
use crate::{bare, check_env, find_program, time_limit};

/// The exec service (key `exec`).
#[derive(Debug, Default, Clone, Copy)]
pub struct Exec;

/// Whether the grant lets the caller run `program`: a bare name, and both
/// `exec:run` and `exec:<program>`. The host checks `exec:run` too; this
/// keeps a direct `dispatch` caller to the same rule.
fn allowed(ctx: &CallCtx, program: &str) -> bool {
    bare(program) && ctx.allows("exec:run") && ctx.allows(&format!("exec:{program}"))
}

impl ExecService<CallCtx> for Exec {
    fn run<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: x::RunRequest,
    ) -> rt::BoxFuture<'a, Result<x::RunReply, ExecError>> {
        Box::pin(async move {
            let x::RunRequest {
                program,
                args,
                cwd,
                stdin,
                timeout_ms,
                env,
            } = req;
            if !allowed(ctx, &program) {
                return Err(ExecError::ExecNotAllowed { program });
            }
            check_env(&env).map_err(|why| ExecError::Other(bad_argument(why.to_string())))?;
            let Some(ms) = time_limit(timeout_ms) else {
                return Err(ExecError::Other(bad_argument(
                    "TimeoutMs 0 is no time limit: give at least 1",
                )));
            };
            let Some(path) = find_program(&program) else {
                return Err(ExecError::ExecNotFound { program });
            };
            let cwd = match cwd.as_deref() {
                Some(dir) => ctx.resolve_one(dir, true),
                None => ctx.workspace_root(),
            }
            .map_err(ExecError::Other)?;
            if !cwd.is_dir() {
                return Err(ExecError::Other(bad_argument(format!(
                    "Cwd {} is no folder",
                    cwd.display()
                ))));
            }
            let job = Job {
                program: path,
                args,
                cwd,
                stdin,
                env: env.into_iter().collect(),
                timeout_ms: ms,
            };
            match spawn_run(job).await {
                Ok(ran) => Ok(x::RunReply {
                    code: ran.code,
                    stdout: ran.stdout,
                    stderr: ran.stderr,
                    truncated: ran.truncated,
                }),
                Err(Failure::TimedOut) => Err(ExecError::ExecTimedOut { program, ms }),
                Err(Failure::Start(e)) => {
                    Err(ExecError::ExecNotFound { program }.with_cause(e.to_string()))
                }
                Err(Failure::Wait(e)) => Err(ExecError::Other(internal(format!(
                    "waiting for {program} failed: {e}"
                )))),
            }
        })
    }

    fn has<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: x::HasRequest,
    ) -> rt::BoxFuture<'a, Result<x::HasReply, ExecError>> {
        Box::pin(async move {
            Ok(x::HasReply {
                found: allowed(ctx, &req.program) && find_program(&req.program).is_some(),
            })
        })
    }
}

impl Hosted for Exec {
    fn key(&self) -> &'static str {
        "exec"
    }

    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        method: &str,
        args: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        exec::dispatch(self, ctx, method, args)
    }

    fn paths(&self, method: &str, args: &[u8]) -> Paths {
        match (method, x::RunRequest::decode(args)) {
            ("run", Ok(r)) => {
                Paths::Listed(vec![PathAccess::write(r.cwd.unwrap_or_else(|| ".".into()))])
            }
            _ => Paths::Unknown,
        }
    }
}
