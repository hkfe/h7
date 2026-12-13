//! The durable job store: `<home>/plugin-data/<plugin>/jobs.json`.
//!
//! A plugin's `h7.job` records its jobs here (start, checkpoint, progress,
//! end) so that they outlive a reload and a server restart; `h7 plugin jobs`
//! reads them through the server. Every change is a read, a change of one
//! record and an atomic write (a temporary file renamed over the old one),
//! under one lock per file for the whole process, so the plugin thread and
//! the server never write over each other's change.
//!
//! Jobs run at least once: a crash between a side effect and the checkpoint
//! after it replays that step. The store only keeps what it is told.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use h7_protocol::plugin::{JobInfo, JobStatus};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The most a job's `args`, a checkpoint or a result may take, as JSON.
pub const MAX_JOB_JSON_BYTES: usize = 64 * 1024;

/// The most jobs a plugin keeps; the oldest finished ones go first.
pub const MAX_JOBS: usize = 200;

/// A job resumed this many times without a new checkpoint fails.
pub const MAX_RESUMES_WITHOUT_CHECKPOINT: u32 = 3;

/// One job as stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobRecord {
    #[serde(flatten)]
    pub info: JobInfo,
    #[serde(default)]
    pub args: Value,
    /// The last checkpoint (`job.state`); null before the first.
    #[serde(default)]
    pub state: Value,
    /// What a finished job returned.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub result: Value,
    /// Why a failed job failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Someone asked to cancel it; the job ends cancelled at its next
    /// checkpoint or progress, or at once when its plugin cancels its task.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cancel_requested: bool,
    /// Resumes since the last checkpoint (the crash-loop guard).
    #[serde(default)]
    pub resumes_since_checkpoint: u32,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct JobsFile {
    #[serde(default)]
    jobs: Vec<JobRecord>,
    #[serde(default)]
    next: u64,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum JobError {
    #[error("{0} is larger than {MAX_JOB_JSON_BYTES} bytes as JSON")]
    TooLarge(&'static str),
    #[error("a job with key {0:?} is already running")]
    KeyTaken(String),
    #[error("no job {0}")]
    NotFound(String),
    #[error("cannot write the job store: {0}")]
    Io(String),
}

/// The lock of each store file, for the whole process.
static LOCKS: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn lock_for(path: &Path) -> Arc<Mutex<()>> {
    let mut locks = LOCKS.lock().unwrap_or_else(PoisonError::into_inner);
    Arc::clone(locks.entry(path.to_path_buf()).or_default())
}

fn json_bytes(value: &Value) -> usize {
    serde_json::to_vec(value).map_or(usize::MAX, |v| v.len())
}

fn check_size(value: &Value, what: &'static str) -> Result<(), JobError> {
    if json_bytes(value) > MAX_JOB_JSON_BYTES {
        return Err(JobError::TooLarge(what));
    }
    Ok(())
}

/// One plugin's job store.
#[derive(Debug, Clone)]
pub struct JobStore {
    plugin: String,
    path: PathBuf,
}

impl JobStore {
    /// The store of `plugin`, in its data directory under the H7 home.
    pub fn for_plugin(plugin: &str) -> JobStore {
        JobStore::at(
            plugin,
            h7_protocol::paths::plugin_data_dir(plugin).join("jobs.json"),
        )
    }

    pub fn at(plugin: &str, path: PathBuf) -> JobStore {
        JobStore {
            plugin: plugin.to_owned(),
            path,
        }
    }

    /// Every job, oldest first. A missing or unreadable file is no jobs.
    pub fn list(&self) -> Vec<JobRecord> {
        let lock = lock_for(&self.path);
        let _held = lock.lock().unwrap_or_else(PoisonError::into_inner);
        self.read().jobs
    }

    pub fn get(&self, id: &str) -> Option<JobRecord> {
        self.list().into_iter().find(|j| j.info.id == id)
    }

    /// Records a new running job and returns it. `key`: at most one job
    /// that has not ended per key.
    pub fn create(
        &self,
        name: &str,
        key: Option<String>,
        args: Value,
        now_ms: u64,
    ) -> Result<JobRecord, JobError> {
        check_size(&args, "the job's args")?;
        self.change(|file| {
            if let Some(key) = &key
                && file
                    .jobs
                    .iter()
                    .any(|j| j.info.key.as_ref() == Some(key) && !j.info.status.is_final())
            {
                return Err(JobError::KeyTaken(key.clone()));
            }
            file.next += 1;
            let record = JobRecord {
                info: JobInfo {
                    plugin: self.plugin.clone(),
                    id: format!("{}-{}", now_ms, file.next),
                    name: name.to_owned(),
                    key,
                    status: JobStatus::Running,
                    progress: String::new(),
                    started_at_ms: now_ms,
                    resumes: 0,
                },
                args,
                state: Value::Null,
                result: Value::Null,
                error: None,
                cancel_requested: false,
                resumes_since_checkpoint: 0,
            };
            file.jobs.push(record.clone());
            // The oldest finished jobs make room.
            while file.jobs.len() > MAX_JOBS {
                match file.jobs.iter().position(|j| j.info.status.is_final()) {
                    Some(at) => {
                        file.jobs.remove(at);
                    }
                    None => break,
                }
            }
            Ok(record)
        })
    }

    /// Changes job `id` with `edit` and returns it as written.
    pub fn update(
        &self,
        id: &str,
        edit: impl FnOnce(&mut JobRecord) -> Result<(), JobError>,
    ) -> Result<JobRecord, JobError> {
        self.change(|file| {
            let job = file
                .jobs
                .iter_mut()
                .find(|j| j.info.id == id)
                .ok_or_else(|| JobError::NotFound(id.to_owned()))?;
            edit(job)?;
            Ok(job.clone())
        })
    }

    /// The new checkpoint of job `id`; it also resets the crash-loop guard.
    pub fn checkpoint(&self, id: &str, state: Value) -> Result<JobRecord, JobError> {
        check_size(&state, "a checkpoint")?;
        self.update(id, |job| {
            job.state = state;
            job.resumes_since_checkpoint = 0;
            Ok(())
        })
    }

    /// Ends job `id` (unless it ended already).
    pub fn finish(
        &self,
        id: &str,
        status: JobStatus,
        result: Value,
        error: Option<String>,
    ) -> Result<JobRecord, JobError> {
        let result = if json_bytes(&result) > MAX_JOB_JSON_BYTES {
            return self.finish(
                id,
                JobStatus::Failed,
                Value::Null,
                Some(JobError::TooLarge("the job's result").to_string()),
            );
        } else {
            result
        };
        self.update(id, |job| {
            if !job.info.status.is_final() {
                job.info.status = status;
                job.result = result;
                job.error = error;
            }
            Ok(())
        })
    }

    fn read(&self) -> JobsFile {
        std::fs::read_to_string(&self.path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    fn change<T>(
        &self,
        edit: impl FnOnce(&mut JobsFile) -> Result<T, JobError>,
    ) -> Result<T, JobError> {
        let lock = lock_for(&self.path);
        let _held = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let mut file = self.read();
        let out = edit(&mut file)?;
        self.write(&file)?;
        Ok(out)
    }

    fn write(&self, file: &JobsFile) -> Result<(), JobError> {
        let io = |error: std::io::Error| JobError::Io(format!("{}: {error}", self.path.display()));
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(io)?;
        }
        let text = serde_json::to_vec_pretty(file).map_err(|e| JobError::Io(e.to_string()))?;
        let mut tmp = self.path.clone().into_os_string();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        std::fs::write(&tmp, text).map_err(io)?;
        if let Err(error) = std::fs::rename(&tmp, &self.path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(io(error));
        }
        Ok(())
    }
}

/// Every plugin's jobs under the H7 home (`plugin-data/*/jobs.json`), or
/// only `plugin`'s; oldest first within a plugin.
pub fn all_jobs(plugin: Option<&str>) -> Vec<JobRecord> {
    let root = h7_protocol::paths::home_dir().join("plugin-data");
    let mut names: Vec<String> = match plugin {
        Some(name) => vec![name.to_owned()],
        None => std::fs::read_dir(&root)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|d| d.path().join("jobs.json").is_file())
            .filter_map(|d| d.file_name().to_str().map(str::to_owned))
            .collect(),
    };
    names.sort();
    names
        .iter()
        .flat_map(|name| JobStore::for_plugin(name).list())
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use serde_json::json;

    fn store() -> (tempfile::TempDir, JobStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = JobStore::at("p", dir.path().join("jobs.json"));
        (dir, store)
    }

    #[test]
    fn a_job_is_created_checkpointed_and_finished_on_disk() {
        let (_dir, store) = store();
        let job = store.create("ship", None, json!({"text": "x"}), 5).unwrap();
        assert_eq!(job.info.status, JobStatus::Running);
        assert_eq!(job.info.plugin, "p");
        store
            .update(&job.info.id, |j| {
                j.resumes_since_checkpoint = 2;
                Ok(())
            })
            .unwrap();
        let saved = store.checkpoint(&job.info.id, json!({"step": 2})).unwrap();
        assert_eq!(saved.resumes_since_checkpoint, 0);
        store
            .finish(&job.info.id, JobStatus::Done, json!({"pr": 7}), None)
            .unwrap();
        // A second end changes nothing.
        store
            .finish(
                &job.info.id,
                JobStatus::Failed,
                Value::Null,
                Some("late".into()),
            )
            .unwrap();
        let read = JobStore::at("p", store.path.clone())
            .get(&job.info.id)
            .unwrap();
        assert_eq!(read.info.status, JobStatus::Done);
        assert_eq!(read.state, json!({"step": 2}));
        assert_eq!(read.result, json!({"pr": 7}));
    }

    #[test]
    fn a_key_holds_one_live_job_and_sizes_are_capped() {
        let (_dir, store) = store();
        let one = store
            .create("ship", Some("issue-1".into()), Value::Null, 1)
            .unwrap();
        assert_eq!(
            store.create("ship", Some("issue-1".into()), Value::Null, 2),
            Err(JobError::KeyTaken("issue-1".into()))
        );
        store
            .finish(&one.info.id, JobStatus::Cancelled, Value::Null, None)
            .unwrap();
        assert!(
            store
                .create("ship", Some("issue-1".into()), Value::Null, 3)
                .is_ok()
        );
        let big = json!("x".repeat(MAX_JOB_JSON_BYTES));
        assert_eq!(
            store.create("ship", None, big.clone(), 4),
            Err(JobError::TooLarge("the job's args"))
        );
        assert_eq!(
            store.checkpoint(&one.info.id, big),
            Err(JobError::TooLarge("a checkpoint"))
        );
        assert_eq!(
            store.update("nope", |_| Ok(())),
            Err(JobError::NotFound("nope".into()))
        );
    }
}
