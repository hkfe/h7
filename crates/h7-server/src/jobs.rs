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
//!
//! A file that does not parse is never written over: the next change moves it
//! aside to `jobs.json.damaged-<ms>` (logged) and starts an empty store.
//!
//! A job id is `<plugin>-<started ms>-<n>`, unique across plugins.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use h7_protocol::plugin::{JobInfo, JobStatus};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The most a job's `args`, a checkpoint or a result may take, as JSON.
pub const MAX_JOB_JSON_BYTES: usize = 64 * 1024;

/// The most jobs a plugin keeps: the oldest finished ones make room, and a
/// start is refused when all of them are unfinished.
pub const MAX_JOBS: usize = 200;

/// The resume that makes this many without a new checkpoint fails the job.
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
    #[error("{MAX_JOBS} jobs are unfinished; one must end before another starts")]
    Full,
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

    /// Holds the store's lock on another thread for `time`, from the moment this returns: what
    /// a slow disk (or a virus scanner busy with a build) does to everyone who reads or writes
    /// the store. For tests.
    #[doc(hidden)]
    pub fn stall_for(&self, time: std::time::Duration) {
        let lock = lock_for(&self.path);
        let (held, wait) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _held = lock.lock().unwrap_or_else(PoisonError::into_inner);
            let _ = held.send(());
            std::thread::sleep(time);
        });
        let _ = wait.recv();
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
            if file.jobs.len() >= MAX_JOBS {
                // The oldest finished job makes room.
                let at = file
                    .jobs
                    .iter()
                    .position(|j| j.info.status.is_final())
                    .ok_or(JobError::Full)?;
                file.jobs.remove(at);
            }
            file.next += 1;
            let record = JobRecord {
                info: JobInfo {
                    plugin: self.plugin.clone(),
                    id: format!("{}-{}-{}", self.plugin, now_ms, file.next),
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

    /// The store; a missing file is empty. `Err` holds why a file that is
    /// there cannot be read.
    fn try_read(&self) -> Result<JobsFile, String> {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => serde_json::from_str(&text).map_err(|e| e.to_string()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(JobsFile::default()),
            Err(error) => Err(error.to_string()),
        }
    }

    /// The store for reading: one that cannot be read lists no jobs.
    fn read(&self) -> JobsFile {
        self.try_read().unwrap_or_else(|error| {
            tracing::warn!(path = %self.path.display(), %error, "cannot read the job store");
            JobsFile::default()
        })
    }

    fn change<T>(
        &self,
        edit: impl FnOnce(&mut JobsFile) -> Result<T, JobError>,
    ) -> Result<T, JobError> {
        let lock = lock_for(&self.path);
        let _held = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let mut file = match self.try_read() {
            Ok(file) => file,
            Err(error) => {
                // Kept for whoever wants to recover it; never written over.
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis());
                let mut aside = self.path.clone().into_os_string();
                aside.push(format!(".damaged-{now}"));
                std::fs::rename(&self.path, &aside).map_err(|e| {
                    JobError::Io(format!(
                        "{} cannot be read ({error}) nor moved aside: {e}",
                        self.path.display()
                    ))
                })?;
                tracing::warn!(path = %self.path.display(), %error, aside = ?aside, "the job store could not be read; moved aside, starting empty");
                JobsFile::default()
            }
        };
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

/// The plugins with a job store (`plugin-data/*/jobs.json`); only names
/// read from the directory, so a name given by a client never becomes a path.
pub fn plugins_with_jobs() -> Vec<String> {
    let root = h7_protocol::paths::home_dir().join("plugin-data");
    let mut names: Vec<String> = std::fs::read_dir(&root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|d| d.path().join("jobs.json").is_file())
        .filter_map(|d| d.file_name().to_str().map(str::to_owned))
        .collect();
    names.sort();
    names
}

/// Every plugin's jobs under the H7 home, or only `plugin`'s (when it has a
/// store); oldest first within a plugin.
pub fn all_jobs(plugin: Option<&str>) -> Vec<JobRecord> {
    let names: Vec<String> = plugins_with_jobs()
        .into_iter()
        .filter(|n| plugin.is_none_or(|p| p == n))
        .collect();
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

    #[test]
    fn ids_name_the_plugin_and_a_full_store_refuses_a_start() {
        let (_dir, store) = store();
        let first = store.create("ship", None, Value::Null, 9).unwrap();
        assert!(first.info.id.starts_with("p-9-"), "{}", first.info.id);
        for n in 1..MAX_JOBS {
            store.create("ship", None, Value::Null, n as u64).unwrap();
        }
        assert_eq!(
            store.create("ship", None, Value::Null, 0),
            Err(JobError::Full)
        );
        // A finished job makes room, and is the one that goes.
        store
            .finish(&first.info.id, JobStatus::Done, Value::Null, None)
            .unwrap();
        store.create("ship", None, Value::Null, 0).unwrap();
        assert_eq!(store.list().len(), MAX_JOBS);
        assert!(store.get(&first.info.id).is_none());
    }

    #[test]
    fn a_damaged_store_is_moved_aside_not_written_over() {
        let (dir, store) = store();
        std::fs::write(&store.path, "{ not json").unwrap();
        assert!(store.list().is_empty());
        store.create("ship", None, Value::Null, 1).unwrap();
        let aside: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("jobs.json.damaged-")
            })
            .collect();
        assert_eq!(aside.len(), 1);
        assert_eq!(
            std::fs::read_to_string(aside[0].path()).unwrap(),
            "{ not json"
        );
        assert_eq!(store.list().len(), 1);
    }
}
