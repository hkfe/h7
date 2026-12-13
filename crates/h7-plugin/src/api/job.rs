//! `h7.job`: durable jobs, the store side. The prelude runs each job as a
//! task and calls these to record it in `<home>/plugin-data/<plugin>/jobs.json`
//! (see `h7_server::jobs`); the plugin reaches only its own store.
//!
//! `h7.job.define(name, fn)` is made while the plugin loads; after the load,
//! [`after_load`] fails every unfinished job whose name was not defined.

use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use h7_protocol::plugin::JobStatus;
use h7_server::jobs::{JobError, JobRecord, JobStore, MAX_RESUMES_WITHOUT_CHECKPOINT};
use mlua::{Lua, Table, Value};

use super::sessions::text_arg;
use super::{ApiContext, host_fn};
use crate::convert::{from_lua, to_lua};
use crate::error::{ErrorCode, HostError};
use crate::prelude::reply;

/// The `h7.has` names this module answers for.
pub(crate) const FEATURES: &[&str] = &["jobs"];

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn job_error(error: JobError) -> HostError {
    let code = match &error {
        JobError::TooLarge(_) => ErrorCode::Limit,
        JobError::KeyTaken(_) => ErrorCode::InvalidArgument,
        JobError::NotFound(_) => ErrorCode::NotFound,
        JobError::Full => ErrorCode::Limit,
        JobError::Io(_) => ErrorCode::Internal,
    };
    HostError::new(code, error.to_string())
}

fn json(lua: &Lua, value: Value, what: &str) -> Result<serde_json::Value, HostError> {
    from_lua(lua, value).map_err(|e| HostError::invalid_argument(format!("{what}: {e}")))
}

fn record(lua: &Lua, record: &JobRecord) -> Result<Value, HostError> {
    to_lua(lua, record).map_err(|e| HostError::new(ErrorCode::Internal, e.to_string()))
}

/// Fails every unfinished job of `plugin` whose name `defined` does not hold.
pub fn after_load(plugin: &str, defined: &std::collections::BTreeSet<String>) {
    let store = JobStore::for_plugin(plugin);
    for job in store.list() {
        if job.info.status.is_final() || defined.contains(&job.info.name) {
            continue;
        }
        let why = format!("job {} is no longer defined", job.info.name);
        if let Err(error) = store.finish(
            &job.info.id,
            JobStatus::Failed,
            serde_json::Value::Null,
            Some(why),
        ) {
            tracing::warn!(plugin, %error, "cannot fail an undefined job");
        }
    }
}

pub(super) fn install(lua: &Lua, raw: &Table, cx: &Rc<ApiContext>) -> mlua::Result<()> {
    let store = || JobStore::for_plugin(&cx.name);

    // job_define(name): only while loading; the prelude keeps the function.
    let registry = Rc::clone(&cx.registry);
    raw.set(
        "job_define",
        host_fn(lua, move |lua, name: Value| {
            let result = (|| {
                let name = text_arg(&name, "h7.job.define(name, fn): the name")?;
                let mut registry = registry.borrow_mut();
                if !registry.open {
                    return Err(HostError::invalid_argument(
                        "h7.job.define can only be called while the plugin loads",
                    ));
                }
                if !registry.jobs.insert(name.clone()) {
                    return Err(HostError::invalid_argument(format!(
                        "h7.job.define: job {name} is defined twice"
                    )));
                }
                Ok(())
            })();
            reply(lua, result)
        })?,
    )?;

    let s = store();
    raw.set(
        "job_create",
        host_fn(lua, move |lua, (name, key, args): (Value, Value, Value)| {
            let result = (|| {
                let name = text_arg(&name, "h7.job.start(name, args, opts): the name")?;
                let key = match key {
                    Value::Nil => None,
                    other => Some(text_arg(&other, "h7.job.start: opts.key")?),
                };
                let args = json(lua, args, "h7.job.start: args")?;
                let created = s.create(&name, key, args, now_ms()).map_err(job_error)?;
                record(lua, &created)
            })();
            reply(lua, result)
        })?,
    )?;

    let s = store();
    raw.set(
        "job_get",
        host_fn(lua, move |lua, id: Value| {
            let result = (|| {
                let id = text_arg(&id, "h7.job: the job id")?;
                match s.get(&id) {
                    Some(job) => record(lua, &job),
                    None => Ok(Value::Nil),
                }
            })();
            reply(lua, result)
        })?,
    )?;

    let s = store();
    raw.set(
        "job_list",
        host_fn(lua, move |lua, ()| {
            let jobs: Vec<_> = s.list().into_iter().map(|j| j.info).collect();
            let result =
                to_lua(lua, &jobs).map_err(|e| HostError::new(ErrorCode::Internal, e.to_string()));
            reply(lua, result)
        })?,
    )?;

    let s = store();
    raw.set(
        "job_checkpoint",
        host_fn(lua, move |lua, (id, state): (Value, Value)| {
            let result = (|| {
                let id = text_arg(&id, "job:checkpoint: the job id")?;
                let state = json(lua, state, "job:checkpoint(state)")?;
                let job = s.checkpoint(&id, state).map_err(job_error)?;
                Ok(job.cancel_requested)
            })();
            reply(lua, result)
        })?,
    )?;

    let s = store();
    raw.set(
        "job_progress",
        host_fn(lua, move |lua, (id, text): (Value, Value)| {
            let result = (|| {
                let id = text_arg(&id, "job:progress: the job id")?;
                let text = text_arg(&text, "job:progress(text)")?;
                let text: String = text.chars().take(200).collect();
                let job = s
                    .update(&id, |j| {
                        j.info.progress = text;
                        Ok(())
                    })
                    .map_err(job_error)?;
                Ok(job.cancel_requested)
            })();
            reply(lua, result)
        })?,
    )?;

    // job_resume(id): counts a resume; nil when the crash-loop guard failed the job.
    let s = store();
    raw.set(
        "job_resume",
        host_fn(lua, move |lua, id: Value| {
            let result = (|| {
                let id = text_arg(&id, "h7.job: the job id")?;
                let job = s
                    .update(&id, |j| {
                        j.info.resumes += 1;
                        j.resumes_since_checkpoint += 1;
                        Ok(())
                    })
                    .map_err(job_error)?;
                if job.resumes_since_checkpoint >= MAX_RESUMES_WITHOUT_CHECKPOINT {
                    let why = format!(
                        "job {} was resumed {} times without a new checkpoint",
                        job.info.name, MAX_RESUMES_WITHOUT_CHECKPOINT
                    );
                    s.finish(&id, JobStatus::Failed, serde_json::Value::Null, Some(why))
                        .map_err(job_error)?;
                    return Ok(Value::Nil);
                }
                record(lua, &job)
            })();
            reply(lua, result)
        })?,
    )?;

    let s = store();
    raw.set(
        "job_cancel_request",
        host_fn(lua, move |lua, id: Value| {
            let result = (|| {
                let id = text_arg(&id, "h7.job.cancel(id)")?;
                s.update(&id, |j| {
                    if !j.info.status.is_final() {
                        j.cancel_requested = true;
                    }
                    Ok(())
                })
                .map_err(job_error)?;
                Ok(())
            })();
            reply(lua, result)
        })?,
    )?;

    // job_finish(id, status, result, error)
    let s = store();
    raw.set(
        "job_finish",
        host_fn(
            lua,
            move |lua, (id, status, value, error): (Value, Value, Value, Value)| {
                let result = (|| {
                    let id = text_arg(&id, "h7.job: the job id")?;
                    let status = match text_arg(&status, "h7.job: the status")?.as_str() {
                        "done" => JobStatus::Done,
                        "failed" => JobStatus::Failed,
                        "cancelled" => JobStatus::Cancelled,
                        other => {
                            return Err(HostError::invalid_argument(format!(
                                "h7.job: an end is done, failed or cancelled, not {other}"
                            )));
                        }
                    };
                    // A result that is not JSON fails the job rather than losing why.
                    let (value, error) = match json(lua, value, "the job's result") {
                        Ok(value) => (
                            value,
                            match error {
                                Value::Nil => None,
                                other => Some(text_arg(&other, "h7.job: the error")?),
                            },
                        ),
                        Err(bad) => (serde_json::Value::Null, Some(bad.message)),
                    };
                    let status = if status == JobStatus::Done && error.is_some() {
                        JobStatus::Failed
                    } else {
                        status
                    };
                    s.finish(&id, status, value, error).map_err(job_error)?;
                    Ok(())
                })();
                reply(lua, result)
            },
        )?,
    )?;
    Ok(())
}
