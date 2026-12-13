//! `/jobs`: the plugins' durable jobs (`h7.job`) in the inline list. Each row
//! is a job with its state, plugin and age; Enter shows one job's details and
//! `c` cancels it after a y/n. The list comes from `plugin.jobs`, a cancel goes
//! out as `plugin.job_cancel`.

use crossterm::event::{KeyCode, KeyEvent};
use h7_protocol::plugin::{JobInfo, JobStatus};

use super::glyphs::Glyphs;
use super::popup::{Entry, Lead, LeadStyle};
use super::theme::Tone;
use super::transcript::sanitize;

/// What the `/jobs` list shows and where it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobsView {
    /// Running jobs first, then the newest.
    pub jobs: Vec<JobInfo>,
    /// An index into `jobs`.
    pub selected: usize,
    /// Enter: the selected job's details instead of the list.
    pub detail: bool,
    /// `c`: the id of the job waiting for y/n before it is cancelled.
    pub confirm: Option<String>,
    /// The first list has arrived.
    pub loaded: bool,
    /// What the last request (or key) could not do.
    pub error: Option<String>,
}

/// What a key in the jobs view asks the app to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobsStep {
    Stay,
    /// Esc on the list: back to the input.
    Close,
    /// `y` after `c`: cancel the job with this id.
    Cancel(String),
}

impl JobsView {
    /// A new list from the server: the selection stays on the same job when
    /// it is still listed.
    pub fn listed(&mut self, mut jobs: Vec<JobInfo>) {
        let kept = self.selected_job().map(|j| j.id.clone());
        jobs.sort_by(|a, b| {
            (a.status.is_final(), std::cmp::Reverse(a.started_at_ms))
                .cmp(&(b.status.is_final(), std::cmp::Reverse(b.started_at_ms)))
        });
        self.selected = kept
            .and_then(|id| jobs.iter().position(|j| j.id == id))
            .unwrap_or(0);
        self.jobs = jobs;
        self.loaded = true;
        self.error = None;
        if self.jobs.is_empty() {
            self.detail = false;
        }
        if self
            .confirm
            .as_ref()
            .is_some_and(|id| !self.jobs.iter().any(|j| &j.id == id))
        {
            self.confirm = None;
        }
    }

    pub fn selected_job(&self) -> Option<&JobInfo> {
        self.jobs.get(self.selected)
    }

    /// What `key` does here.
    pub fn key(&mut self, key: &KeyEvent) -> JobsStep {
        let letter = super::keys::typed_char(key).map(|c| c.to_ascii_lowercase());
        if let Some(id) = self.confirm.take() {
            // Only `y` cancels; any other key keeps the job.
            return if letter == Some('y') {
                JobsStep::Cancel(id)
            } else {
                JobsStep::Stay
            };
        }
        match (key.code, letter) {
            (KeyCode::Esc, _) if self.detail => self.detail = false,
            (KeyCode::Esc, _) => return JobsStep::Close,
            (KeyCode::Enter, _) => self.detail = !self.detail && !self.jobs.is_empty(),
            (KeyCode::Up, _) if !self.detail => self.selected = self.selected.saturating_sub(1),
            (KeyCode::Down, _) if !self.detail => {
                self.selected = (self.selected + 1).min(self.jobs.len().saturating_sub(1));
            }
            (_, Some('c')) => self.ask_cancel(),
            _ => {}
        }
        JobsStep::Stay
    }

    fn ask_cancel(&mut self) {
        let Some(job) = self.selected_job() else {
            return;
        };
        if job.status.is_final() {
            self.error = Some(format!("the job is already {}", job.status.as_str()));
        } else {
            let id = job.id.clone();
            self.error = None;
            self.confirm = Some(id);
        }
    }

    /// The list's rows: a state glyph, the job's name (and key), its plugin
    /// and progress, and its state and age on the right.
    pub fn entries(&self, now_ms: u64, g: &Glyphs) -> Vec<Entry> {
        self.jobs
            .iter()
            .map(|job| {
                let (glyph, tone) = state_mark(job.status, g);
                let name = match &job.key {
                    Some(key) => format!("{} [{}]", sanitize(&job.name), sanitize(key)),
                    None => sanitize(&job.name),
                };
                let mut detail = sanitize(&job.plugin);
                if !job.progress.is_empty() {
                    detail.push_str(&format!(" {} {}", g.sep, sanitize(&job.progress)));
                }
                Entry {
                    label: name,
                    detail,
                    tag: format!(
                        "{} {}",
                        job.status.as_str(),
                        age(now_ms.saturating_sub(job.started_at_ms))
                    ),
                    current: false,
                    disabled: None,
                    danger: false,
                    lead: vec![Lead {
                        text: format!("{glyph} "),
                        style: LeadStyle::Tone(tone),
                    }],
                    tag_tone: Some(tone),
                }
            })
            .collect()
    }

    /// The selected job's details, one field a row.
    pub fn detail_entries(&self, now_ms: u64) -> Vec<Entry> {
        let Some(job) = self.selected_job() else {
            return Vec::new();
        };
        let started = now_ms.saturating_sub(job.started_at_ms);
        let mut fields = vec![
            ("job", sanitize(&job.name)),
            ("plugin", sanitize(&job.plugin)),
            ("id", sanitize(&job.id)),
        ];
        if let Some(key) = &job.key {
            fields.push(("key", sanitize(key)));
        }
        fields.push(("state", job.status.as_str().to_owned()));
        fields.push(("started", format!("{} ago", age(started))));
        fields.push(("resumed", times(job.resumes)));
        if !job.progress.is_empty() {
            fields.push(("progress", sanitize(&job.progress)));
        }
        fields
            .into_iter()
            .map(|(name, value)| Entry {
                label: format!("{name:<9}{value}"),
                detail: String::new(),
                tag: String::new(),
                current: false,
                disabled: None,
                danger: false,
                lead: Vec::new(),
                tag_tone: None,
            })
            .collect()
    }

    /// The dim line under the list: the question while a cancel waits for
    /// y/n, else the last error, else the count.
    pub fn note(&self, g: &Glyphs) -> String {
        if let Some(id) = &self.confirm {
            let name = self
                .jobs
                .iter()
                .find(|j| &j.id == id)
                .map_or_else(|| sanitize(id), |j| sanitize(&j.name));
            return format!("cancel {name}? y/n");
        }
        if let Some(error) = &self.error {
            return sanitize(error);
        }
        if self.detail {
            return format!("esc back {} c cancel", g.sep);
        }
        let running = self.jobs.iter().filter(|j| !j.status.is_final()).count();
        format!(
            "{running} running {} {} in all {} enter details {} c cancel",
            g.sep,
            self.jobs.len(),
            g.sep,
            g.sep
        )
    }
}

/// The glyph and tone of a job's state.
fn state_mark(status: JobStatus, g: &Glyphs) -> (&'static str, Tone) {
    match status {
        JobStatus::Running => (g.dot_on, Tone::Accent),
        JobStatus::Done => (g.done, Tone::Ok),
        JobStatus::Failed => (g.failed, Tone::Err),
        JobStatus::Cancelled => (g.interrupted, Tone::Dim),
        JobStatus::Unknown => (g.pending, Tone::Dim),
    }
}

/// A short age: `12s`, `5m`, `3h`, `2d`.
pub fn age(ms: u64) -> String {
    let secs = ms / 1000;
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m", secs / 60),
        3600..86400 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86400),
    }
}

fn times(n: u32) -> String {
    match n {
        0 => "never".to_owned(),
        1 => "once".to_owned(),
        n => format!("{n} times"),
    }
}

/// Unix time in milliseconds, for the ages.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crossterm::event::KeyModifiers;

    fn job(id: &str, status: JobStatus, started_at_ms: u64) -> JobInfo {
        JobInfo {
            plugin: "fanout".into(),
            id: id.into(),
            name: format!("build-{id}"),
            key: None,
            status,
            progress: String::new(),
            started_at_ms,
            resumes: 0,
        }
    }

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn g() -> &'static Glyphs {
        &crate::tui::glyphs::UNICODE
    }

    #[test]
    fn running_jobs_come_first_then_the_newest_and_the_selection_follows_its_job() {
        let mut view = JobsView::default();
        view.listed(vec![
            job("a", JobStatus::Done, 3_000),
            job("b", JobStatus::Running, 1_000),
            job("c", JobStatus::Failed, 5_000),
            job("d", JobStatus::Running, 2_000),
        ]);
        let ids: Vec<&str> = view.jobs.iter().map(|j| j.id.as_str()).collect();
        assert_eq!(ids, ["d", "b", "c", "a"]);
        view.key(&press(KeyCode::Down));
        assert_eq!(view.selected_job().unwrap().id, "b");
        view.listed(vec![
            job("b", JobStatus::Running, 1_000),
            job("e", JobStatus::Running, 9_000),
        ]);
        assert_eq!(view.selected_job().unwrap().id, "b");
    }

    #[test]
    fn rows_show_state_plugin_and_age() {
        let mut view = JobsView::default();
        let mut running = job("a", JobStatus::Running, 0);
        running.key = Some("pr-7".into());
        running.progress = "3/5 files".into();
        view.listed(vec![running, job("b", JobStatus::Done, 0)]);
        let rows = view.entries(125_000, g());
        assert_eq!(rows[0].label, "build-a [pr-7]");
        assert_eq!(rows[0].detail, format!("fanout {} 3/5 files", g().sep));
        assert_eq!(rows[0].tag, "running 2m");
        assert_eq!(rows[0].tag_tone, Some(Tone::Accent));
        assert_eq!(rows[1].tag, "done 2m");
        assert_eq!(rows[1].tag_tone, Some(Tone::Ok));
    }

    #[test]
    fn enter_shows_the_details_and_esc_goes_back_then_closes() {
        let mut view = JobsView::default();
        view.listed(vec![job("a", JobStatus::Running, 0)]);
        assert_eq!(view.key(&press(KeyCode::Enter)), JobsStep::Stay);
        assert!(view.detail);
        let fields: Vec<String> = view
            .detail_entries(61_000)
            .into_iter()
            .map(|e| e.label)
            .collect();
        assert!(fields.contains(&"id       a".to_owned()), "{fields:?}");
        assert!(fields.contains(&"started  1m ago".to_owned()), "{fields:?}");
        assert!(fields.contains(&"resumed  never".to_owned()), "{fields:?}");
        assert_eq!(view.key(&press(KeyCode::Esc)), JobsStep::Stay);
        assert!(!view.detail);
        assert_eq!(view.key(&press(KeyCode::Esc)), JobsStep::Close);
    }

    #[test]
    fn c_asks_first_and_only_y_cancels() {
        let mut view = JobsView::default();
        view.listed(vec![job("a", JobStatus::Running, 0)]);
        assert_eq!(view.key(&press(KeyCode::Char('c'))), JobsStep::Stay);
        assert_eq!(view.note(g()), "cancel build-a? y/n");
        assert_eq!(view.key(&press(KeyCode::Char('n'))), JobsStep::Stay);
        assert_eq!(view.confirm, None);
        view.key(&press(KeyCode::Char('c')));
        assert_eq!(
            view.key(&press(KeyCode::Char('y'))),
            JobsStep::Cancel("a".into())
        );
        // From the details too.
        view.key(&press(KeyCode::Enter));
        view.key(&press(KeyCode::Char('c')));
        assert_eq!(
            view.key(&press(KeyCode::Char('y'))),
            JobsStep::Cancel("a".into())
        );
    }

    #[test]
    fn a_finished_job_cannot_be_cancelled() {
        let mut view = JobsView::default();
        view.listed(vec![job("a", JobStatus::Done, 0)]);
        view.key(&press(KeyCode::Char('c')));
        assert_eq!(view.confirm, None);
        assert_eq!(view.note(g()), "the job is already done");
    }

    #[test]
    fn ages_are_short() {
        assert_eq!(age(0), "0s");
        assert_eq!(age(59_999), "59s");
        assert_eq!(age(60_000), "1m");
        assert_eq!(age(3_600_000), "1h");
        assert_eq!(age(90_000_000), "1d");
    }
}
