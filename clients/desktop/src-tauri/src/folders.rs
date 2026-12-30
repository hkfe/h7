//! The folders the user picked in the system's dialog, and the names of the
//! files below them, for `@` in the message box.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::dialogs::Asker;
use crate::files::{self, Listed};

/// How long the page waits for a list of files. The walk ends itself long
/// before, but not while a network drive keeps it waiting.
const FILES: Duration = Duration::from_secs(10);

const NOT_PICKED: &str = "that folder was not picked in this window";

/// They are the app's, not a link's: they outlive a reconnect.
pub struct Folders {
    /// The system's dialogs, one at a time with those of the links.
    asker: Asker,
    /// As the page was given them.
    picked: Mutex<HashSet<String>>,
    /// Held while files are listed: one walk at a time.
    listing: Arc<tokio::sync::Mutex<()>>,
}

impl Folders {
    pub fn new(asker: Asker) -> Folders {
        Folders {
            asker,
            picked: Mutex::default(),
            listing: Arc::default(),
        }
    }

    fn picked(&self) -> MutexGuard<'_, HashSet<String>> {
        self.picked.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Lets the user pick a folder, for a new thread. None if they cancel.
    pub async fn pick(&self) -> Result<Option<String>, String> {
        let mut noes = self.asker.turn()?;
        let picked = self.asker.dialogs().pick_folder().await.ok().flatten();
        noes.answered(picked.is_some(), Instant::now());
        drop(noes);
        let Some(folder) = picked else {
            return Ok(None);
        };
        // The protocol's folders are text: one that is not has no name in it.
        let folder = (folder.into_os_string().into_string())
            .map_err(|name| format!("{} has a name that is not Unicode", name.display()))?;
        self.picked().insert(folder.clone());
        Ok(Some(folder))
    }

    /// The names of the files below `folder`, which must be one the user
    /// picked.
    pub async fn files(&self, folder: String) -> Result<Listed, String> {
        self.list_with(folder, files::list).await
    }

    /// `files` with the walk given, so a test can have one that is stuck.
    async fn list_with(
        &self,
        folder: String,
        walk: impl FnOnce(&Path) -> Result<Listed, String> + Send + 'static,
    ) -> Result<Listed, String> {
        if !self.picked().contains(&folder) {
            return Err(NOT_PICKED.into());
        }
        let Ok(alone) = self.listing.clone().try_lock_owned() else {
            return Err("busy: another list of files is being made".into());
        };
        let walk = tokio::task::spawn_blocking(move || {
            // Until the walk ends, not until the page stops waiting: one
            // that is stuck is not joined by others.
            let _alone = alone;
            walk(Path::new(&folder))
        });
        match tokio::time::timeout(FILES, walk).await {
            Ok(listed) => listed.map_err(|e| e.to_string())?,
            Err(_) => Err("that folder takes too long to read".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use tokio::sync::oneshot;
    use tokio::time::timeout;

    use super::*;
    use crate::dialogs::fake::{Shown, fake};

    const WAIT: Duration = Duration::from_secs(5);

    impl Folders {
        fn add(&self, folder: String) {
            self.picked().insert(folder);
        }
    }

    #[tokio::test]
    async fn a_folder_that_was_picked_is_remembered_and_only_one_dialog_shows() {
        let (dialogs, mut shown) = fake();
        let folders = Arc::new(Folders::new(Asker::new(Arc::new(dialogs))));
        let picking = tokio::spawn({
            let folders = folders.clone();
            async move { folders.pick().await }
        });
        let Some(Shown::PickFolder(pick)) = timeout(WAIT, shown.recv()).await.unwrap() else {
            panic!("no picker");
        };
        assert!(folders.pick().await.is_err());
        pick.send(Some("/a/folder".into())).unwrap();
        assert_eq!(picking.await.unwrap(), Ok(Some("/a/folder".into())));
        assert!(folders.picked().contains("/a/folder"));
    }

    #[tokio::test]
    async fn files_are_listed_only_in_a_folder_that_was_picked() {
        let temp = tempfile::tempdir().unwrap();
        for name in ["picked/a", "other/c", "picked/sub/d"] {
            let file = temp.path().join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "").unwrap();
        }
        let at = |name: &str| temp.path().join(name).to_str().unwrap().to_owned();
        let folders = Folders::new(Asker::new(Arc::new(fake().0)));
        let files = async |name: &str| folders.files(at(name)).await.map(|listed| listed.files);
        let refused = Err(NOT_PICKED.to_owned());
        assert_eq!(files("picked").await, refused);
        folders.add(at("picked"));
        assert_eq!(files("picked").await.unwrap(), ["a", "sub/d"]);
        // Not one near it, over it or below it, however it is written.
        for name in [
            "",
            "other",
            "picked/sub",
            "picked/../other",
            "picked/.",
            "picke",
        ] {
            assert_eq!(files(name).await, refused, "{name}");
        }
        for name in ["", ".", "picked", "~"] {
            let listed = folders.files(name.into()).await;
            assert_eq!(listed, Err(NOT_PICKED.into()), "{name}");
        }

        // One walk at a time.
        let walking = folders.listing.clone().try_lock_owned().unwrap();
        assert!(files("picked").await.unwrap_err().starts_with("busy"));
        drop(walking);
        assert!(files("picked").await.is_ok());

        // Not the whole disk, though it is picked.
        folders.add("/".into());
        assert!(folders.files("/".into()).await.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn a_stuck_list_of_files_is_given_up_but_not_joined_by_another() {
        let folders = Arc::new(Folders::new(Asker::new(Arc::new(fake().0))));
        folders.add("/stuck".into());
        let none = || Listed {
            files: Vec::new(),
            more: false,
        };
        let another = async || {
            folders
                .list_with("/stuck".into(), move |_| Ok(none()))
                .await
        };

        // A walk that goes on until `go_on` is dropped.
        let (go_on, stuck) = std::sync::mpsc::channel::<()>();
        let (tell, walking) = oneshot::channel();
        let first = tokio::spawn({
            let folders = folders.clone();
            async move {
                let walk = move |_: &Path| {
                    let _ = tell.send(());
                    let _ = stuck.recv();
                    Ok(none())
                };
                folders.list_with("/stuck".into(), walk).await
            }
        });
        walking.await.unwrap();
        assert!(another().await.unwrap_err().starts_with("busy"));

        // The clock stands still but for this, as a blocking task runs.
        tokio::time::advance(FILES - Duration::from_secs(1)).await;
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
        assert!(!first.is_finished());
        tokio::time::advance(Duration::from_secs(2)).await;
        let gave_up = first.await.unwrap();
        assert_eq!(gave_up, Err("that folder takes too long to read".into()));

        // The page has its answer; the walk is still there.
        assert!(another().await.unwrap_err().starts_with("busy"));
        drop(go_on);
        drop(folders.listing.lock().await);
        assert_eq!(another().await, Ok(none()));
    }
}
