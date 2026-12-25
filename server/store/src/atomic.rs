//! Atomic whole-file writes (Task 2).

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn enospc() -> io::Error {
        #[cfg(windows)]
        return io::Error::from_raw_os_error(112);
        #[cfg(not(windows))]
        return io::Error::from_raw_os_error(28);
    }

    fn files(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_write_replaces_the_file_whole() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "a much longer old text").unwrap();
        write(&path, b"new").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(files(dir.path()), ["config.toml"]);
    }

    #[test]
    fn a_full_disk_midway_keeps_the_old_file_and_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("threads.json");
        fs::write(&path, "old").unwrap();
        let failed = write_via(
            &path,
            b"new and longer",
            Mode::Private,
            Flush::Yes,
            || Ok(()),
            |file, bytes| {
                file.write_all(&bytes[..4])?;
                Err(enospc())
            },
        );
        assert!(is_disk_full(&failed.unwrap_err()));
        assert_eq!(fs::read_to_string(&path).unwrap(), "old");
        assert_eq!(files(dir.path()), ["threads.json"]);
    }

    #[test]
    fn a_failure_before_the_rename_keeps_the_old_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chats.json");
        fs::write(&path, "old").unwrap();
        let failed = write_checked(&path, b"new", || Err(enospc()));
        assert!(is_disk_full(&failed.unwrap_err()));
        assert_eq!(fs::read_to_string(&path).unwrap(), "old");
        assert_eq!(files(dir.path()), ["chats.json"]);
    }

    #[test]
    fn an_unsynced_write_replaces_the_file_whole_without_a_sync() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pre-commit");
        fs::write(&path, "old").unwrap();
        let before = syncs();
        write_unsynced_keeping_mode(&path, b"new").unwrap();
        assert_eq!(syncs(), before);
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        write(&path, b"again").unwrap();
        assert_eq!(syncs(), before + 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_private_file_stays_owner_only_and_a_shared_one_shared() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let private = dir.path().join("threads.json");
        let shared = dir.path().join("config.toml");
        for path in [&private, &shared] {
            fs::write(path, "old").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
        }
        write(&private, b"new").unwrap();
        assert_eq!(mode(&private), 0o600);
        write_keeping_mode(&shared, b"new", || Ok(())).unwrap();
        assert_eq!(mode(&shared), 0o644);
    }

    #[test]
    fn a_stale_temporary_file_is_skipped_and_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.json");
        let stale = dir
            .path()
            .join(format!("f.json.{}-0.tmp", std::process::id()));
        fs::write(&stale, "old").unwrap();
        let (temp, _file) = new_temp(&path, &AtomicU64::new(0)).unwrap();
        assert_ne!(temp, stale);
        assert_eq!(fs::read_to_string(stale).unwrap(), "old");
    }

    #[test]
    fn only_temporary_files_of_this_writer_are_temporary() {
        for (name, of) in [
            ("threads.json.12-0.tmp", "threads.json"),
            ("threads.json.bad.12-345.tmp", "threads.json.bad"),
            ("run.state.7-1.tmp", "run.state"),
        ] {
            assert_eq!(temp_of(name), Some(of), "{name}");
        }
        for name in [
            "threads.json",
            "threads.json.backup.tmp",
            "threads.json.12.tmp",
            "threads.json.12-.tmp",
            "threads.json.-1.tmp",
            "threads.json.a-1.tmp",
            ".12-0.tmp",
            "12-0.tmp",
        ] {
            assert_eq!(temp_of(name), None, "{name}");
        }
    }

    #[test]
    fn temporary_files_are_removed_and_others_kept() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "run.state.9-3.tmp",
            "run.state",
            "mine.tmp",
            "config.toml.8-0.tmp",
        ] {
            fs::write(dir.path().join(name), "").unwrap();
        }
        remove_temps(dir.path(), |name| name == "run.state");
        assert_eq!(
            files(dir.path()),
            ["config.toml.8-0.tmp", "mine.tmp", "run.state"]
        );
    }

    #[test]
    fn a_file_another_program_holds_open_is_tried_again() {
        assert!(held_open(&io::ErrorKind::PermissionDenied.into()));
        assert!(held_open(&io::Error::from_raw_os_error(32)));
        assert!(held_open(&io::Error::from_raw_os_error(33)));
        assert!(!held_open(&io::ErrorKind::NotFound.into()));
    }

    #[test]
    fn a_renamed_file_and_its_directory_can_be_synced() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("a.tmp"), dir.path().join("a"));
        fs::write(&from, "x").unwrap();
        replace(&from, &to).unwrap();
        sync_dir(dir.path()).unwrap();
        assert_eq!(files(dir.path()), ["a"]);
    }

    #[test]
    fn full_disks_and_quotas_are_known_by_kind_and_by_code() {
        assert!(is_disk_full(&enospc()));
        assert!(is_disk_full(&io::ErrorKind::StorageFull.into()));
        assert!(is_disk_full(&io::ErrorKind::QuotaExceeded.into()));
        assert!(!is_disk_full(&io::ErrorKind::PermissionDenied.into()));
    }
}
