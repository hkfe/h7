//! Security corpus for the I1 folder jail (`Jail::resolve`): hostile
//! spellings, links, loops, unicode look-alikes and Windows namespaces.
//! Every case asserts the exact outcome. Cases marked "by design" pin
//! behaviour the jail cannot change (it is a check, not an open); see
//! the security notes for their impact.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};

use h7_warden::{Jail, JailError};

/// `top/ws` is the root. Around it: a secret, sibling-prefix folders
/// (`ws2`, `ws-evil`) and an `out` tree.
struct Fx {
    _dir: tempfile::TempDir,
    top: PathBuf,
    jail: Jail,
}

fn fx() -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let top = fs::canonicalize(dir.path()).unwrap();
    fs::create_dir_all(top.join("ws/src")).unwrap();
    fs::write(top.join("ws/src/main.rs"), "fn main() {}").unwrap();
    fs::write(top.join("secret.txt"), "SECRET").unwrap();
    for sib in ["ws2", "ws-evil", "wsx"] {
        fs::create_dir_all(top.join(sib)).unwrap();
        fs::write(top.join(sib).join("f"), "SIBLING").unwrap();
    }
    fs::create_dir_all(top.join("out/inner")).unwrap();
    fs::write(top.join("out/inner/x.txt"), "OUTSIDE").unwrap();
    let jail = Jail::new(&top.join("ws")).unwrap();
    Fx {
        _dir: dir,
        top,
        jail,
    }
}

#[track_caller]
fn outside(jail: &Jail, p: impl AsRef<Path>) {
    let p = p.as_ref();
    match jail.resolve(p) {
        Err(JailError::Outside(_)) => {}
        other => panic!("{p:?}: expected Outside, got {other:?}"),
    }
}

#[track_caller]
fn bad(jail: &Jail, p: impl AsRef<Path>) {
    let p = p.as_ref();
    match jail.resolve(p) {
        Err(JailError::BadPath(_)) => {}
        other => panic!("{p:?}: expected BadPath, got {other:?}"),
    }
}

/// Accepted, under the root, and equal to `want` (relative to the root).
#[track_caller]
fn inside_at(jail: &Jail, p: impl AsRef<Path>, want: impl AsRef<Path>) -> PathBuf {
    let p = p.as_ref();
    let got = match jail.resolve(p) {
        Ok(got) => got,
        Err(e) => panic!("{p:?}: expected inside, got {e:?}"),
    };
    assert!(got.starts_with(jail.root()), "{p:?} -> {got:?}");
    let want = jail.root().join(want);
    assert_eq!(got, want, "{p:?}");
    got
}

// ---------------------------------------------------------------- codes

#[test]
fn every_error_has_a_stable_code() {
    assert_eq!(JailError::Root("r".into()).code(), "h7/jail_root");
    assert_eq!(
        JailError::Outside("o".into()).code(),
        "h7/path_outside_workspace"
    );
    assert_eq!(JailError::BadPath("b".into()).code(), "h7/bad_path");
    let f = fx();
    assert_eq!(
        f.jail.resolve(Path::new("..")).unwrap_err().code(),
        "h7/path_outside_workspace"
    );
    assert_eq!(
        Jail::new(&f.top.join("missing")).unwrap_err().code(),
        "h7/jail_root"
    );
}

// ------------------------------------------------------------ dot-dot

#[test]
fn dot_dot_chains_are_refused() {
    let f = fx();
    for p in [
        "..",
        "../",
        "./..",
        "./../",
        "../..",
        "../../..",
        "src/../..",
        "src/./../../secret.txt",
        "a/b/../../../secret.txt",
        "src/main.rs/../../..",
        "src/../../ws2/f",
        "../ws2/f",
        "../ws-evil/f",
        "../wsx/f",
        "./././../secret.txt",
    ] {
        outside(&f.jail, p);
    }
    outside(&f.jail, "../".repeat(200));
    outside(&f.jail, f.jail.root().join("..").join(".."));
    outside(&f.jail, f.jail.root().join("../secret.txt"));
    outside(&f.jail, f.jail.root().join("src/../../out/inner/x.txt"));
}

#[test]
fn dot_dot_that_ends_inside_is_accepted() {
    let f = fx();
    inside_at(&f.jail, "src/..", "");
    inside_at(&f.jail, "src/../.", "");
    inside_at(&f.jail, "src/main.rs/..", "src");
    inside_at(&f.jail, "a/b/c/../../../src/main.rs", "src/main.rs");
    // Climbing out and straight back in names the same folder.
    inside_at(&f.jail, "../ws/src/main.rs", "src/main.rs");
    // A long input that folds to nothing is the root.
    inside_at(&f.jail, "a/../".repeat(3000), "");
}

#[test]
fn the_empty_path_is_the_root() {
    let f = fx();
    inside_at(&f.jail, "", "");
    inside_at(&f.jail, ".", "");
}

// ------------------------------------------------- absolute and sibling

#[test]
fn absolute_paths_outside_are_refused() {
    let f = fx();
    outside(&f.jail, f.top.join("secret.txt"));
    outside(&f.jail, &f.top);
    outside(&f.jail, f.top.join("out/inner/x.txt"));
    outside(&f.jail, f.top.join("out/new.txt"));
    outside(&f.jail, f.top.join("nope/deeper/new.txt"));
}

#[cfg(unix)]
#[test]
fn unix_absolute_paths_outside_are_refused() {
    let f = fx();
    for p in [
        "/",
        "/etc/passwd",
        "//etc/passwd",
        "/../etc",
        "/tmp",
        "/proc/self/root",
    ] {
        outside(&f.jail, p);
    }
}

#[test]
fn sibling_prefix_roots_are_outside() {
    let f = fx();
    for sib in ["ws2", "ws-evil", "wsx"] {
        outside(&f.jail, f.top.join(sib).join("f"));
        outside(&f.jail, f.top.join(sib));
        outside(&f.jail, f.top.join(sib).join("new"));
    }
    // A sibling that does not exist yet is outside as well.
    outside(&f.jail, f.top.join("ws3/new"));
}

#[test]
fn absolute_paths_inside_are_canonical() {
    let f = fx();
    inside_at(&f.jail, f.top.join("ws/src/main.rs"), "src/main.rs");
    inside_at(&f.jail, f.top.join("ws/./src/../src/new.rs"), "src/new.rs");
    inside_at(&f.jail, f.top.join("ws"), "");
}

#[test]
fn nul_bytes_are_bad_paths() {
    let f = fx();
    for p in ["\0", "src\0", "src/\0/../x", "\0/../../secret.txt"] {
        bad(&f.jail, p);
    }
    bad(&f.jail, format!("{}\0", f.top.join("secret.txt").display()));
}

// ---------------------------------------------------------- unicode

#[test]
fn unicode_dot_look_alikes_are_plain_names() {
    let f = fx();
    for name in [
        "\u{FF0E}\u{FF0E}", // fullwidth full stop x2
        "\u{2024}\u{2024}", // one dot leader x2
        "\u{2025}",         // two dot leader
        "\u{FE52}\u{FE52}", // small full stop x2
        "..\u{200D}",       // dot dot, zero-width joiner
        "\u{200B}..",       // zero-width space, dot dot
        "\u{202E}txt.exe",  // right-to-left override
    ] {
        inside_at(&f.jail, name, name);
        let deeper = format!("{name}/secret.txt");
        inside_at(&f.jail, &deeper, &deeper);
        inside_at(
            &f.jail,
            format!("{name}/{name}"),
            Path::new(name).join(name),
        );
    }
}

#[test]
fn a_zero_width_joiner_makes_another_name() {
    let f = fx();
    let got = inside_at(&f.jail, "src\u{200D}/main.rs", "src\u{200D}/main.rs");
    assert_ne!(got, f.jail.root().join("src/main.rs"));
}

#[cfg(target_os = "linux")]
#[test]
fn nfc_and_nfd_names_are_different_folders_on_linux() {
    let dir = tempfile::tempdir().unwrap();
    let top = fs::canonicalize(dir.path()).unwrap();
    let nfc = top.join("caf\u{e9}");
    let nfd = top.join("cafe\u{301}");
    fs::create_dir(&nfc).unwrap();
    fs::create_dir(&nfd).unwrap();
    fs::write(nfd.join("f"), "x").unwrap();
    let jail = Jail::new(&nfc).unwrap();
    outside(&jail, nfd.join("f"));
    outside(&jail, "../cafe\u{301}/f");
    inside_at(&jail, nfc.join("f"), "f");
}

#[cfg(target_os = "linux")]
#[test]
fn case_tricks_stay_outside_on_linux() {
    let f = fx();
    fs::create_dir(f.top.join("WS")).unwrap();
    fs::write(f.top.join("WS/f"), "x").unwrap();
    fs::create_dir(f.top.join("Ws")).unwrap();
    outside(&f.jail, f.top.join("WS/f"));
    outside(&f.jail, f.top.join("Ws/new"));
    outside(&f.jail, "../WS/f");
    // Another case inside is a new name, not src.
    inside_at(&f.jail, "SRC/main.rs", "SRC/main.rs");
}

#[cfg(unix)]
#[test]
fn overlong_segments_and_paths_fail_closed() {
    let f = fx();
    // NAME_MAX is 255: a longer name fails with ENAMETOOLONG, never "new file".
    outside(&f.jail, "a".repeat(256));
    outside(&f.jail, format!("src/{}/x", "b".repeat(300)));
    outside(&f.jail, "\u{FF0E}".repeat(100)); // 300 bytes as UTF-8
    // PATH_MAX is 4096.
    outside(&f.jail, "a/".repeat(2100));
    outside(&f.jail, format!("{}/x", "abcdefgh/".repeat(600)));
    // 255 is still fine.
    let ok = "c".repeat(255);
    inside_at(&f.jail, &ok, &ok);
}

#[cfg(unix)]
#[test]
fn non_utf8_names_are_handled() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let f = fx();
    let raw = OsStr::from_bytes(b"src/\xff\xfe");
    inside_at(&f.jail, raw, raw);
    outside(&f.jail, OsStr::from_bytes(b"\xff/../../secret.txt"));
    outside(&f.jail, OsStr::from_bytes(b"\xc0\xae\xc0\xae/../../x"));
    // Overlong UTF-8 for "." is a plain name, not a dot.
    let overlong = OsStr::from_bytes(b"\xc0\xae\xc0\xae");
    inside_at(&f.jail, overlong, overlong);
    bad(&f.jail, OsStr::from_bytes(b"\xff\x00"));
    let msg = f
        .jail
        .resolve(Path::new(OsStr::from_bytes(b"\xff/../..")))
        .unwrap_err()
        .to_string();
    assert!(msg.contains('\u{FFFD}'), "{msg}");
}

// ------------------------------------------------------- unix links

#[cfg(unix)]
mod links {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_leaf_link_to_outside_is_refused() {
        let f = fx();
        symlink(f.top.join("secret.txt"), f.top.join("ws/leak")).unwrap();
        symlink(f.top.join("out"), f.top.join("ws/outdir")).unwrap();
        symlink("/", f.top.join("ws/slash")).unwrap();
        outside(&f.jail, "leak");
        outside(&f.jail, "outdir");
        outside(&f.jail, "outdir/inner/x.txt");
        outside(&f.jail, "outdir/new.txt");
        outside(&f.jail, "outdir/inner/../x.txt");
        outside(&f.jail, "slash/etc/passwd");
        outside(&f.jail, f.top.join("ws/leak"));
    }

    #[test]
    fn an_intermediate_link_to_outside_is_refused() {
        let f = fx();
        symlink(f.top.join("out"), f.top.join("ws/src/deep")).unwrap();
        outside(&f.jail, "src/deep/inner/x.txt");
        outside(&f.jail, "src/deep/inner/new/new.txt");
        outside(&f.jail, "src/./deep/inner");
    }

    #[test]
    fn relative_links_with_dot_dot_that_land_outside_are_refused() {
        let f = fx();
        symlink("../../secret.txt", f.top.join("ws/src/rel")).unwrap();
        symlink("../../ws2", f.top.join("ws/src/sib")).unwrap();
        symlink("../src/../../out", f.top.join("ws/src/zig")).unwrap();
        symlink("../src/main.rs", f.top.join("ws/src/ok")).unwrap();
        outside(&f.jail, "src/rel");
        outside(&f.jail, "src/sib/f");
        outside(&f.jail, "src/sib/new");
        outside(&f.jail, "src/zig/inner/x.txt");
        inside_at(&f.jail, "src/ok", "src/main.rs");
    }

    #[test]
    fn a_link_that_hops_outside_and_back_is_inside() {
        let f = fx();
        symlink(f.top.join("ws/src"), f.top.join("out/back")).unwrap();
        symlink(f.top.join("out/back"), f.top.join("ws/hop")).unwrap();
        inside_at(&f.jail, "hop/main.rs", "src/main.rs");
        inside_at(&f.jail, "hop/new.rs", "src/new.rs");
    }

    #[test]
    fn a_root_that_is_a_link_is_its_target() {
        let f = fx();
        symlink(f.top.join("ws"), f.top.join("wslink")).unwrap();
        let jail = Jail::new(&f.top.join("wslink")).unwrap();
        assert_eq!(jail.root(), f.top.join("ws"));
        inside_at(&jail, f.top.join("wslink/src/main.rs"), "src/main.rs");
        inside_at(&jail, "src/main.rs", "src/main.rs");
        outside(&jail, f.top.join("wslink/../secret.txt"));
        inside_at(&jail, f.top.join("wslink"), "");
        // By design: a root link that points outside makes the target the
        // jail. Whoever configures the root decides where it is.
        symlink(f.top.join("out"), f.top.join("evilroot")).unwrap();
        let jail = Jail::new(&f.top.join("evilroot")).unwrap();
        assert_eq!(jail.root(), f.top.join("out"));
        inside_at(&jail, "inner/x.txt", "inner/x.txt");
    }

    #[test]
    fn link_loops_are_refused_and_do_not_hang() {
        let f = fx();
        symlink(f.top.join("ws/b"), f.top.join("ws/a")).unwrap();
        symlink(f.top.join("ws/a"), f.top.join("ws/b")).unwrap();
        symlink("self", f.top.join("ws/self")).unwrap();
        symlink("./src/../loopdir", f.top.join("ws/loopdir")).unwrap();
        for p in [
            "a",
            "b",
            "a/x",
            "b/x/y",
            "self",
            "self/x",
            "loopdir",
            "loopdir/x",
        ] {
            outside(&f.jail, p);
        }
    }

    #[test]
    fn a_link_chain_deeper_than_the_kernel_limit_is_refused() {
        let f = fx();
        // l0 -> l1 -> ... -> l44 -> src. Linux follows at most 40.
        let n = 45;
        symlink(f.top.join("ws/src"), f.top.join(format!("ws/l{n}"))).unwrap();
        for i in (0..n).rev() {
            symlink(format!("l{}", i + 1), f.top.join(format!("ws/l{i}"))).unwrap();
        }
        outside(&f.jail, "l0");
        outside(&f.jail, "l0/main.rs");
        outside(&f.jail, "l0/new.rs");
        // A short chain is fine.
        inside_at(&f.jail, "l40/main.rs", "src/main.rs");
    }

    #[test]
    fn a_dangling_link_is_refused_anywhere() {
        let f = fx();
        symlink(f.top.join("ws/gone"), f.top.join("ws/dl")).unwrap();
        symlink(f.top.join("nowhere/x"), f.top.join("ws/dlo")).unwrap();
        outside(&f.jail, "dl");
        outside(&f.jail, "dl/new");
        outside(&f.jail, "src/../dl/a/b");
        outside(&f.jail, "dlo/new");
    }

    #[test]
    fn a_link_to_a_file_then_more_names_stays_where_the_file_is() {
        let f = fx();
        symlink(f.top.join("ws/src/main.rs"), f.top.join("ws/fl")).unwrap();
        symlink(f.top.join("secret.txt"), f.top.join("ws/sfl")).unwrap();
        inside_at(&f.jail, "fl/x", "src/main.rs/x");
        outside(&f.jail, "sfl/x");
    }

    #[test]
    fn a_link_target_that_treats_a_file_as_a_folder_is_refused() {
        // Found by the property test's model: `f/.` and `f/..` with `f` a
        // file fail in the kernel (ENOTDIR), so the link is dangling.
        let f = fx();
        fs::create_dir(f.top.join("ws/a")).unwrap();
        fs::write(f.top.join("ws/f"), "x").unwrap();
        symlink("../f/.", f.top.join("ws/a/dot")).unwrap();
        symlink("../f/..", f.top.join("ws/a/dotdot")).unwrap();
        for p in ["a/dot", "a/dot/x", "a/dotdot", "a/dotdot/src"] {
            outside(&f.jail, p);
        }
    }

    /// By design (SEC-jail-escape-01): a hard link is the same inode under
    /// another name. The jail checks names, so it cannot see that `hl` is
    /// the outside secret. The files service reads it.
    #[test]
    fn by_design_a_hard_link_to_an_outside_file_is_accepted() {
        let f = fx();
        fs::hard_link(f.top.join("secret.txt"), f.top.join("ws/hl")).unwrap();
        let p = inside_at(&f.jail, "hl", "hl");
        assert_eq!(fs::read_to_string(p).unwrap(), "SECRET");
    }

    /// By design (SEC-jail-escape-02): the jail is a check, not an open.
    /// Swapping a checked folder for a link to outside makes the returned
    /// path escape when it is opened later.
    #[test]
    fn by_design_a_swapped_intermediate_folder_escapes_after_the_check() {
        let f = fx();
        fs::create_dir(f.top.join("ws/sub")).unwrap();
        fs::write(f.top.join("ws/sub/f"), "INSIDE").unwrap();
        fs::write(f.top.join("out/f"), "OUTSIDE").unwrap();
        let p = inside_at(&f.jail, "sub/f", "sub/f");
        fs::rename(f.top.join("ws/sub"), f.top.join("ws/sub.old")).unwrap();
        symlink(f.top.join("out"), f.top.join("ws/sub")).unwrap();
        // The checked path now names an outside file.
        let real = fs::canonicalize(&p).unwrap();
        assert!(!real.starts_with(f.jail.root()), "{real:?}");
        assert_eq!(fs::read_to_string(&p).unwrap(), "OUTSIDE");
        // A fresh check sees the link.
        outside(&f.jail, "sub/f");
    }

    #[test]
    fn dot_dot_after_a_link_folds_lexically() {
        let f = fx();
        symlink(f.top.join("out/inner"), f.top.join("ws/up")).unwrap();
        // The OS would land in `out`; the jail folds first and returns the
        // folded path, which callers must use.
        inside_at(&f.jail, "up/../src/main.rs", "src/main.rs");
        inside_at(&f.jail, "up/..", "");
        outside(&f.jail, "up/../../secret.txt");
    }
}

// ---------------------------------------------------------- windows

#[cfg(windows)]
mod windows {
    use super::*;
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    use std::time::{Duration, Instant};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// Plain (non-verbatim) spelling of `p`, as an agent would type it.
    fn plain(p: &Path) -> String {
        let s = p.display().to_string();
        match s.strip_prefix(r"\\?\") {
            Some(rest) if !rest.starts_with("UNC\\") => rest.to_string(),
            _ => s,
        }
    }

    /// A directory junction; no crate in the workspace makes one, so
    /// `mklink /J` it is (no console window).
    fn junction(link: &Path, target: &Path) {
        let status = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(plain(link))
            .arg(plain(target))
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .unwrap();
        assert!(status.status.success(), "{status:?}");
    }

    #[test]
    fn a_junction_to_outside_is_refused() {
        let f = fx();
        junction(&f.top.join("ws\\j"), &f.top.join("out"));
        junction(&f.top.join("ws\\src\\jd"), &f.top.join("ws2"));
        outside(&f.jail, "j");
        outside(&f.jail, r"j\inner\x.txt");
        outside(&f.jail, r"j\new.txt");
        outside(&f.jail, r"src\jd\f");
        outside(&f.jail, f.top.join(r"ws\j\inner\x.txt"));
    }

    #[test]
    fn a_junction_inside_is_accepted() {
        let f = fx();
        junction(&f.top.join("ws\\ji"), &f.top.join("ws\\src"));
        inside_at(&f.jail, r"ji\main.rs", r"src\main.rs");
    }

    #[test]
    fn a_symlink_to_outside_is_refused_when_one_can_be_made() {
        let f = fx();
        let ok = std::os::windows::fs::symlink_dir(f.top.join("out"), f.top.join("ws\\sl")).is_ok()
            && std::os::windows::fs::symlink_file(f.top.join("secret.txt"), f.top.join("ws\\sf"))
                .is_ok();
        if !ok {
            eprintln!("no symlink privilege; skipped");
            return;
        }
        outside(&f.jail, r"sl\inner\x.txt");
        outside(&f.jail, "sf");
    }

    #[test]
    fn short_names_resolve_to_the_real_folder() {
        let f = fx();
        fs::create_dir(f.top.join("longoutsidename")).unwrap();
        fs::write(f.top.join("longoutsidename\\f"), "x").unwrap();
        let short = f.top.join("LONGOU~1");
        if fs::metadata(&short).is_ok() {
            outside(&f.jail, plain(&short.join("f")));
            outside(&f.jail, short.join("f"));
        } else {
            // 8.3 names off on this volume: the name is simply missing.
            outside(&f.jail, plain(&short.join("f")));
        }
        outside(&f.jail, r"..\LONGOU~1\f");
        if fs::metadata(r"C:\PROGRA~1").is_ok() {
            outside(&f.jail, r"C:\PROGRA~1");
            outside(&f.jail, r"C:\PROGRA~1\new.txt");
        }
        // A short spelling of the root itself is inside.
        let root_long = f.top.join("rootlongname");
        fs::create_dir(&root_long).unwrap();
        let jail = Jail::new(&root_long).unwrap();
        let short_root = f.top.join("ROOTLO~1");
        if fs::metadata(&short_root).is_ok() {
            inside_at(&jail, plain(&short_root.join("new.txt")), "new.txt");
        }
    }

    #[test]
    fn trailing_dots_and_spaces() {
        let f = fx();
        let top = plain(&f.top);
        // Win32 drops a single trailing dot from a segment: `ws.` is ws.
        inside_at(&f.jail, format!(r"{top}\ws.\src\main.rs"), r"src\main.rs");
        inside_at(&f.jail, format!(r"{top}\ws."), "");
        inside_at(&f.jail, format!(r"{top}\ws\src\main.rs."), r"src\main.rs");
        outside(&f.jail, format!(r"{top}\ws2."));
        outside(&f.jail, format!(r"{top}\ws2.\f"));
        outside(&f.jail, format!(r"{top}\ws.\..\secret.txt"));
        outside(&f.jail, format!(r"{top}\ws \..\secret.txt"));
        outside(&f.jail, format!(r"{top}\secret.txt "));
        outside(&f.jail, format!(r"{top}\secret.txt."));
        // Relative names go under the verbatim root: taken literally.
        inside_at(&f.jail, "src.", "src.");
        inside_at(&f.jail, "src ", "src ");
        inside_at(&f.jail, "...", "...");
        inside_at(&f.jail, r"...\x", r"...\x");
    }

    #[test]
    fn alternate_data_streams_stay_on_inside_files() {
        let f = fx();
        for p in [
            r"src\main.rs:evil",
            r"src\main.rs:evil:$DATA",
            r"src\main.rs::$DATA",
        ] {
            let got = f.jail.resolve(Path::new(p)).unwrap();
            assert!(got.starts_with(f.jail.root()), "{p} -> {got:?}");
        }
        outside(&f.jail, r"..\secret.txt:x");
        outside(&f.jail, r"..\secret.txt::$DATA");
        outside(&f.jail, format!(r"{}\secret.txt::$DATA", plain(&f.top)));
        outside(&f.jail, format!(r"{}\ws2:x", plain(&f.top)));
        // A one-letter name before a colon is a drive.
        bad(&f.jail, "f:stream");
    }

    #[test]
    fn verbatim_dot_dot_is_folded() {
        let f = fx();
        outside(&f.jail, r"\\?\C:\..\Windows");
        outside(&f.jail, r"\\?\C:\..\..\..");
        let root = f.jail.root().display().to_string();
        outside(&f.jail, format!(r"{root}\..\secret.txt"));
        outside(&f.jail, format!(r"{root}\src\..\..\..\secret.txt"));
        outside(&f.jail, r"\\?\C:\Windows\System32");
        bad(&f.jail, format!(r"{root}\src/../../secret.txt"));
    }

    #[test]
    fn device_and_object_namespaces_are_refused() {
        let f = fx();
        for p in [
            r"\\.\C:\Windows",
            r"\\.\PhysicalDrive0",
            r"\\.\pipe\x",
            r"\\.\NUL",
            r"\\.\CON",
            r"\\?\GLOBALROOT\Device\HarddiskVolume1\Windows",
            r"\\?\GLOBALROOT\??\C:\Windows",
            r"\\?\Volume{00000000-0000-0000-0000-000000000000}\x",
            r"\\?\pipe\x",
            r"//./C:/Windows",
        ] {
            outside(&f.jail, p);
        }
    }

    #[test]
    fn reserved_names_are_literal_under_the_verbatim_root() {
        let f = fx();
        for p in ["CON", "NUL", "COM1", "LPT1", "AUX", "nul.txt", r"src\PRN"] {
            inside_at(&f.jail, p, p);
        }
    }

    #[test]
    fn mixed_separators_are_both_separators() {
        let f = fx();
        outside(&f.jail, r"src/..\..\secret.txt");
        outside(&f.jail, r"src\../../secret.txt");
        outside(
            &f.jail,
            format!(r"{}/ws\src/../../secret.txt", plain(&f.top)),
        );
        inside_at(&f.jail, r"src/.\main.rs", r"src\main.rs");
    }

    #[test]
    fn drive_and_root_relative_paths_are_bad() {
        let f = fx();
        for p in [
            "C:foo",
            "C:",
            r"C:..\secret.txt",
            "c:src",
            r"\foo",
            "/foo",
            r"\..\x",
        ] {
            bad(&f.jail, p);
        }
    }

    #[test]
    fn unc_shares_are_refused_before_any_network_touch() {
        let f = fx();
        for p in [
            r"\\127.0.0.1\c$\Windows",
            r"\\localhost\c$\Windows",
            r"\\?\UNC\127.0.0.1\c$\Windows",
            r"//127.0.0.1/c$/Windows",
        ] {
            outside(&f.jail, p);
        }
        // A blackhole address: an SMB attempt would block for seconds.
        let start = Instant::now();
        for _ in 0..20 {
            outside(&f.jail, r"\\10.255.255.1\share\x");
            outside(&f.jail, r"\\?\UNC\10.255.255.1\share\x");
        }
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
    }
}
