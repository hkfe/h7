//! A backend for tests: records every call, keeps a clipboard in memory, fails on demand.
//! Public, so the server's and the client's tests use it; it never touches the desktop.

use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::{Notification, OsBackend, OsError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FakeCall {
    Notify(Notification),
    ClipboardGet,
    ClipboardSet(String),
}

#[derive(Default)]
struct State {
    calls: Vec<FakeCall>,
    clipboard: String,
    fail: Option<OsError>,
}

#[derive(Default)]
pub struct FakeOs {
    state: Mutex<State>,
}

impl FakeOs {
    pub fn new() -> FakeOs {
        FakeOs::default()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Every call so far, oldest first.
    pub fn calls(&self) -> Vec<FakeCall> {
        self.state().calls.clone()
    }

    pub fn clipboard(&self) -> String {
        self.state().clipboard.clone()
    }

    /// What the user "copied".
    pub fn set_clipboard(&self, text: &str) {
        self.state().clipboard = text.to_owned();
    }

    /// From now on every call fails with `error` (`None`: calls succeed again).
    pub fn fail_with(&self, error: Option<OsError>) {
        self.state().fail = error;
    }

    fn record(&self, call: FakeCall) -> Result<MutexGuard<'_, State>, OsError> {
        let mut state = self.state();
        state.calls.push(call);
        match state.fail.clone() {
            Some(error) => Err(error),
            None => Ok(state),
        }
    }
}

impl OsBackend for FakeOs {
    fn notify(&self, notification: &Notification) -> Result<(), OsError> {
        self.record(FakeCall::Notify(notification.clone()))
            .map(drop)
    }
    fn clipboard_get(&self) -> Result<String, OsError> {
        Ok(self.record(FakeCall::ClipboardGet)?.clipboard.clone())
    }
    fn clipboard_set(&self, text: &str) -> Result<(), OsError> {
        self.record(FakeCall::ClipboardSet(text.to_owned()))?
            .clipboard = text.to_owned();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Notification, OsBackend, OsError, UnsupportedOs};

    #[test]
    fn the_fake_records_calls_and_keeps_a_clipboard() {
        let os = FakeOs::new();
        let n = Notification {
            title: "t".into(),
            body: "b".into(),
        };
        os.notify(&n).unwrap();
        os.clipboard_set("hello").unwrap();
        assert_eq!(os.clipboard_get().unwrap(), "hello");
        os.set_clipboard("from the user");
        assert_eq!(os.clipboard(), "from the user");
        assert_eq!(
            os.calls(),
            [
                FakeCall::Notify(n),
                FakeCall::ClipboardSet("hello".into()),
                FakeCall::ClipboardGet
            ]
        );
    }

    #[test]
    fn the_fake_fails_on_demand() {
        let os = FakeOs::new();
        os.fail_with(Some(OsError::Unsupported("no desktop".into())));
        let error = os.clipboard_get().unwrap_err();
        assert_eq!(error.reason(), "unsupported");
        assert_eq!(
            os.calls(),
            [FakeCall::ClipboardGet],
            "a failed call is still recorded"
        );
        os.fail_with(None);
        assert!(os.clipboard_set("x").is_ok());
        assert_eq!(OsError::Failed("x".into()).reason(), "failed");
        let none = UnsupportedOs("why");
        assert_eq!(
            none.clipboard_get().unwrap_err(),
            OsError::Unsupported("why".into())
        );
    }
}
