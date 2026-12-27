//! A live install, update or remove: the `Job` of the Plugins service
//! (`apis/plugins/Plugins.d.luau`). Its step and error are watched values,
//! so `/plugins` can show progress as it happens.

use tokio::sync::watch;

/// Where a job is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Fetching,
    Verifying,
    Checking,
    /// Waiting for the user's answer to core's install or update prompt.
    Confirming,
    Installing,
    Loading,
    Done,
    /// The user said no to the prompt: nothing was changed. Finished,
    /// with no error.
    Declined,
    Failed,
}

impl Step {
    /// The name the Plugins service uses.
    pub fn as_str(self) -> &'static str {
        match self {
            Step::Fetching => "fetching",
            Step::Verifying => "verifying",
            Step::Checking => "checking",
            Step::Confirming => "confirming",
            Step::Installing => "installing",
            Step::Loading => "loading",
            Step::Done => "done",
            Step::Declined => "declined",
            Step::Failed => "failed",
        }
    }

    pub fn finished(self) -> bool {
        matches!(self, Step::Done | Step::Declined | Step::Failed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    pub step: Step,
    pub error: Option<String>,
}

/// One job. Cheap to share: clones watch the same state.
#[derive(Debug, Clone)]
pub struct Job {
    pub name: String,
    state: std::sync::Arc<watch::Sender<State>>,
}

impl Job {
    pub fn new(name: impl Into<String>) -> Job {
        let (state, _) = watch::channel(State {
            step: Step::Fetching,
            error: None,
        });
        Job {
            name: name.into(),
            state: std::sync::Arc::new(state),
        }
    }

    /// Moves to `step`. A finished job stays as it ended.
    pub fn step(&self, step: Step) {
        self.state.send_if_modified(|s| {
            let moves = !s.step.finished() && s.step != step;
            if moves {
                s.step = step;
            }
            moves
        });
    }

    /// Ends the job as failed, with why.
    pub fn fail(&self, error: impl Into<String>) {
        let error = error.into();
        self.state.send_if_modified(|s| {
            if s.step.finished() {
                return false;
            }
            s.step = Step::Failed;
            s.error = Some(error);
            true
        });
    }

    /// Ends the job as declined: the user said no, nothing changed, and
    /// there is no error.
    pub fn decline(&self) {
        self.state.send_if_modified(|s| {
            if s.step.finished() {
                return false;
            }
            s.step = Step::Declined;
            s.error = None;
            true
        });
    }

    pub fn state(&self) -> State {
        self.state.borrow().clone()
    }

    /// A receiver that sees every change from now on.
    pub fn watch(&self) -> watch::Receiver<State> {
        self.state.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_are_seen_and_a_finished_job_stays_finished() {
        let job = Job::new("a");
        assert_eq!(job.name, "a");
        let mut seen = job.watch();
        assert_eq!(job.state().step, Step::Fetching);
        job.step(Step::Verifying);
        assert!(seen.has_changed().unwrap_or(false));
        assert_eq!(seen.borrow_and_update().step, Step::Verifying);
        job.fail("h7/signature: no");
        job.step(Step::Done);
        job.fail("later");
        let state = job.state();
        assert_eq!(state.step, Step::Failed);
        assert_eq!(state.error.as_deref(), Some("h7/signature: no"));
        assert_eq!(Step::Installing.as_str(), "installing");
    }

    #[test]
    fn a_declined_job_is_finished_with_no_error() {
        let job = Job::new("a");
        job.step(Step::Confirming);
        assert_eq!(job.state().step.as_str(), "confirming");
        job.decline();
        job.step(Step::Installing);
        job.fail("later");
        let state = job.state();
        assert_eq!(state.step, Step::Declined);
        assert_eq!(state.step.as_str(), "declined");
        assert!(state.step.finished());
        assert_eq!(state.error, None);
    }
}
