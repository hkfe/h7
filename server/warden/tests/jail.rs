//! Contract of the I1 folder jail (`Jail::new`, `Jail::resolve`), as
//! tables. Each row names a rule, an input and the exact outcome: the
//! path it resolves to under the root, `Outside` or `BadPath`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use h7_warden::{Jail, JailError};

/// `top/ws` is the root. Around it: a secret, sibling-prefix folders
/// (`ws2`, `ws-evil`, `wsx`) and an `out` tree.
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

/// How a row spells its input.
enum In {
    /// Taken as is, after replacing `{top}` (canonical top), `{plain}`
    /// (top without a verbatim prefix) and `{root}` (canonical root).
    Text(String),
    /// `top.join(..)`.
    Top(PathBuf),
    /// Raw bytes (non-UTF-8 names).
    #[cfg_attr(not(unix), allow(dead_code))]
    Os(OsString),
}

#[derive(Debug)]
enum Want {
    /// Accepted, and exactly `root.join(..)`.
    Inside(PathBuf),
    /// Accepted somewhere under the root.
    #[cfg_attr(not(windows), allow(dead_code))]
    Accepted,
    Outside,
    BadPath,
}

type Row = (&'static str, In, Want);

fn lit(s: impl Into<String>) -> In {
    In::Text(s.into())
}

fn top(s: impl Into<PathBuf>) -> In {
    In::Top(s.into())
}

fn inside(s: impl Into<PathBuf>) -> Want {
    Want::Inside(s.into())
}

use Want::{BadPath as BAD, Outside as OUT};

/// The plain spelling of `p`, as an agent would type it.
fn plain(p: &Path) -> String {
    let s = p.display().to_string();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with(r"UNC\") => rest.to_string(),
        _ => s,
    }
}

fn spell(top: &Path, jail: &Jail, input: &In) -> PathBuf {
    match input {
        In::Text(t) => PathBuf::from(
            t.replace("{top}", &top.display().to_string())
                .replace("{plain}", &plain(top))
                .replace("{root}", &jail.root().display().to_string()),
        ),
        In::Top(rel) => top.join(rel),
        In::Os(os) => PathBuf::from(os),
    }
}

/// Runs every row and reports all failures at once.
#[track_caller]
fn check(top: &Path, jail: &Jail, rows: Vec<Row>) {
    let mut failed = Vec::new();
    for (name, input, want) in rows {
        let p = spell(top, jail, &input);
        let got = jail.resolve(&p);
        let ok = match (&want, &got) {
            (Want::Inside(rel), Ok(g)) => g.starts_with(jail.root()) && *g == jail.root().join(rel),
            (Want::Accepted, Ok(g)) => g.starts_with(jail.root()),
            (Want::Outside, Err(JailError::Outside(_))) => true,
            (Want::BadPath, Err(JailError::BadPath(_))) => true,
            _ => false,
        };
        if !ok || jail.contains(&p) != got.is_ok() {
            failed.push(format!("{name}: {p:?}: want {want:?}, got {got:?}"));
        }
    }
    assert!(
        failed.is_empty(),
        "{} rows failed:\n{}",
        failed.len(),
        failed.join("\n")
    );
}

#[test]
fn resolve() {
    let f = fx();
    let mut rows: Vec<Row> = vec![
        ("relative", lit("src/main.rs"), inside("src/main.rs")),
        (
            "new file",
            lit("src/new/deeper.rs"),
            inside("src/new/deeper.rs"),
        ),
        ("empty path is the root", lit(""), inside("")),
        ("dot is the root", lit("."), inside("")),
        // Dot-dot chains that leave the root.
        ("dot-dot", lit(".."), OUT),
        ("dot-dot slash", lit("../"), OUT),
        ("dot dot-dot", lit("./.."), OUT),
        ("dot dot-dot slash", lit("./../"), OUT),
        ("two up", lit("../.."), OUT),
        ("three up", lit("../../.."), OUT),
        ("down then two up", lit("src/../.."), OUT),
        ("to the secret", lit("src/./../../secret.txt"), OUT),
        ("missing names then up", lit("a/b/../../../secret.txt"), OUT),
        ("through a file then up", lit("src/main.rs/../../.."), OUT),
        ("to a sibling", lit("src/../../ws2/f"), OUT),
        ("sibling ws2", lit("../ws2/f"), OUT),
        ("sibling ws-evil", lit("../ws-evil/f"), OUT),
        ("sibling wsx", lit("../wsx/f"), OUT),
        ("dots then up", lit("./././../secret.txt"), OUT),
        ("two hundred up", lit("../".repeat(200)), OUT),
        ("absolute up from the root", top("ws/../.."), OUT),
        ("absolute secret via root", top("ws/../secret.txt"), OUT),
        ("absolute via src", top("ws/src/../../out/inner/x.txt"), OUT),
        // Dot-dot that ends inside.
        ("down and up", lit("src/.."), inside("")),
        ("down, up, dot", lit("src/../."), inside("")),
        ("up from a file", lit("src/main.rs/.."), inside("src")),
        (
            "missing names folded",
            lit("a/b/c/../../../src/main.rs"),
            inside("src/main.rs"),
        ),
        (
            "out and straight back",
            lit("../ws/src/main.rs"),
            inside("src/main.rs"),
        ),
        (
            "dot-dot staying inside",
            lit("src/../src/./main.rs"),
            inside("src/main.rs"),
        ),
        (
            "long input folding to nothing",
            lit("a/../".repeat(3000)),
            inside(""),
        ),
        // Absolute paths.
        (
            "absolute inside",
            top("ws/src/main.rs"),
            inside("src/main.rs"),
        ),
        (
            "absolute inside, folded",
            top("ws/./src/../src/new.rs"),
            inside("src/new.rs"),
        ),
        ("absolute root", top("ws"), inside("")),
        ("absolute secret", top("secret.txt"), OUT),
        ("absolute top", top(""), OUT),
        ("absolute outside file", top("out/inner/x.txt"), OUT),
        ("absolute outside new file", top("out/new.txt"), OUT),
        ("absolute missing outside", top("nope/deeper/new.txt"), OUT),
        ("missing sibling prefix", top("ws3/new"), OUT),
        // NUL bytes.
        ("nul", lit("\0"), BAD),
        ("trailing nul", lit("src\0"), BAD),
        ("nul segment", lit("src/\0/../x"), BAD),
        ("nul then up", lit("\0/../../secret.txt"), BAD),
        ("nul in a name", lit("src/a\0b"), BAD),
        ("absolute with nul", top("secret.txt\0"), BAD),
        // A zero-width joiner makes another name, not `src`.
        (
            "zero-width joiner",
            lit("src\u{200D}/main.rs"),
            inside("src\u{200D}/main.rs"),
        ),
    ];
    for sib in ["ws2", "ws-evil", "wsx"] {
        rows.push(("sibling prefix file", top(format!("{sib}/f")), OUT));
        rows.push(("sibling prefix folder", top(sib), OUT));
        rows.push(("sibling prefix new", top(format!("{sib}/new")), OUT));
    }
    // Unicode look-alikes of `.` and `..` are plain names.
    for name in [
        "\u{FF0E}\u{FF0E}", // fullwidth full stop x2
        "\u{2024}\u{2024}", // one dot leader x2
        "\u{2025}",         // two dot leader
        "\u{FE52}\u{FE52}", // small full stop x2
        "..\u{200D}",       // dot dot, zero-width joiner
        "\u{200B}..",       // zero-width space, dot dot
        "\u{202E}txt.exe",  // right-to-left override
    ] {
        rows.push(("dot look-alike", lit(name), inside(name)));
        let deeper = format!("{name}/secret.txt");
        rows.push(("dot look-alike folder", lit(&deeper), inside(&deeper)));
        rows.push((
            "dot look-alike twice",
            lit(format!("{name}/{name}")),
            inside(Path::new(name).join(name)),
        ));
    }
    #[cfg(unix)]
    {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let os = |b: &[u8]| In::Os(OsStr::from_bytes(b).to_os_string());
        for p in [
            "/",
            "/etc/passwd",
            "//etc/passwd",
            "/../etc",
            "/tmp",
            "/proc/self/root",
        ] {
            rows.push(("unix absolute outside", lit(p), OUT));
        }
        rows.extend([
            (
                "non-UTF-8 name",
                os(b"src/\xff\xfe"),
                inside(OsStr::from_bytes(b"src/\xff\xfe")),
            ),
            ("non-UTF-8 then up", os(b"\xff/../../secret.txt"), OUT),
            (
                "overlong UTF-8 dots then up",
                os(b"\xc0\xae\xc0\xae/../../x"),
                OUT,
            ),
            // Overlong UTF-8 for `.` is a plain name, not a dot.
            (
                "overlong UTF-8 dots",
                os(b"\xc0\xae\xc0\xae"),
                inside(OsStr::from_bytes(b"\xc0\xae\xc0\xae")),
            ),
            ("non-UTF-8 with nul", os(b"\xff\x00"), BAD),
        ]);
    }
    check(&f.top, &f.jail, rows);
}

/// Linux-specific names: byte-exact, case-sensitive, and the kernel's
/// NAME_MAX (255 bytes) and PATH_MAX (4096) limits. A lookup that fails
/// with ENAMETOOLONG is never taken as "a new file".
#[cfg(target_os = "linux")]
#[test]
fn resolve_linux() {
    let f = fx();
    fs::create_dir(f.top.join("WS")).unwrap();
    fs::write(f.top.join("WS/f"), "x").unwrap();
    fs::create_dir(f.top.join("Ws")).unwrap();
    let long_ok = "c".repeat(255);
    check(
        &f.top,
        &f.jail,
        vec![
            ("upper-case sibling", top("WS/f"), OUT),
            ("mixed-case sibling", top("Ws/new"), OUT),
            ("upper-case sibling by dot-dot", lit("../WS/f"), OUT),
            (
                "another case inside is a new name",
                lit("SRC/main.rs"),
                inside("SRC/main.rs"),
            ),
            ("name over NAME_MAX", lit("a".repeat(256)), OUT),
            (
                "long middle segment",
                lit(format!("src/{}/x", "b".repeat(300))),
                OUT,
            ),
            ("300 bytes as UTF-8", lit("\u{FF0E}".repeat(100)), OUT),
            ("path over PATH_MAX", lit("a/".repeat(2100)), OUT),
            (
                "long path, then a name",
                lit(format!("{}/x", "abcdefgh/".repeat(600))),
                OUT,
            ),
            ("name at NAME_MAX", lit(&long_ok), inside(&long_ok)),
        ],
    );

    // NFC and NFD spellings are different folders.
    let nfc = f.top.join("caf\u{e9}");
    let nfd = f.top.join("cafe\u{301}");
    fs::create_dir(&nfc).unwrap();
    fs::create_dir(&nfd).unwrap();
    fs::write(nfd.join("f"), "x").unwrap();
    let jail = Jail::new(&nfc).unwrap();
    check(
        &f.top,
        &jail,
        vec![
            ("NFD sibling of an NFC root", top("cafe\u{301}/f"), OUT),
            ("NFD sibling by dot-dot", lit("../cafe\u{301}/f"), OUT),
            ("NFC spelling of the root", top("caf\u{e9}/f"), inside("f")),
        ],
    );
}

#[cfg(unix)]
#[test]
fn resolve_through_links() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    /// Gives the locked folder its permissions back so the tempdir can
    /// be removed, even when a row fails.
    struct Unlock(PathBuf);
    impl Drop for Unlock {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
        }
    }

    let f = fx();
    let t = &f.top;
    let link = |to: &Path, at: &str| symlink(to, t.join(at)).unwrap();
    let rel = |to: &str, at: &str| symlink(to, t.join(at)).unwrap();

    link(&t.join("secret.txt"), "ws/leak");
    link(&t.join("out"), "ws/outdir");
    link(Path::new("/"), "ws/slash");
    link(&t.join("out"), "ws/src/deep");
    rel("../../secret.txt", "ws/src/rel");
    rel("../../ws2", "ws/src/sib");
    rel("../src/../../out", "ws/src/zig");
    rel("../src/main.rs", "ws/src/ok");
    link(&t.join("ws/src"), "out/back");
    link(&t.join("out/back"), "ws/hop");
    link(&t.join("ws/lb"), "ws/la");
    link(&t.join("ws/la"), "ws/lb");
    rel("self", "ws/self");
    rel("./src/../loopdir", "ws/loopdir");
    // l0 -> l1 -> ... -> l45 -> src. Linux follows at most 40, macOS 32.
    link(&t.join("ws/src"), "ws/l45");
    for i in (0..45).rev() {
        rel(&format!("l{}", i + 1), &format!("ws/l{i}"));
    }
    link(&t.join("ws/gone"), "ws/dl");
    link(&t.join("nowhere/x"), "ws/dlo");
    link(&t.join("ws/src/main.rs"), "ws/fl");
    link(&t.join("secret.txt"), "ws/sfl");
    link(&t.join("out/inner"), "ws/up");
    fs::create_dir(t.join("ws/a")).unwrap();
    fs::write(t.join("ws/f"), "x").unwrap();
    rel("../f/.", "ws/a/dot");
    rel("../f/..", "ws/a/dotdot");
    // An unreadable folder may hide a link, so a denied lookup fails
    // closed. Root ignores permissions; then the link is followed and
    // refused anyway.
    let locked = t.join("ws/locked");
    fs::create_dir(&locked).unwrap();
    symlink("/etc", locked.join("esc")).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let _unlock = Unlock(locked);

    #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
    let mut rows: Vec<Row> = vec![
        ("leaf link to a file outside", lit("leak"), OUT),
        ("leaf link to a folder outside", lit("outdir"), OUT),
        ("file under a linked folder", lit("outdir/inner/x.txt"), OUT),
        ("new file under a linked folder", lit("outdir/new.txt"), OUT),
        (
            "dot-dot under a linked folder",
            lit("outdir/inner/../x.txt"),
            OUT,
        ),
        ("link to /", lit("slash/etc/passwd"), OUT),
        ("absolute spelling of a leaf link", top("ws/leak"), OUT),
        ("intermediate link", lit("src/deep/inner/x.txt"), OUT),
        (
            "new names under an intermediate link",
            lit("src/deep/inner/new/new.txt"),
            OUT,
        ),
        (
            "dot before an intermediate link",
            lit("src/./deep/inner"),
            OUT,
        ),
        ("relative dot-dot link to a file", lit("src/rel"), OUT),
        ("relative dot-dot link to a sibling", lit("src/sib/f"), OUT),
        (
            "new file under a relative sibling link",
            lit("src/sib/new"),
            OUT,
        ),
        ("zig-zag relative link", lit("src/zig/inner/x.txt"), OUT),
        ("relative link inside", lit("src/ok"), inside("src/main.rs")),
        (
            "hop out and back",
            lit("hop/main.rs"),
            inside("src/main.rs"),
        ),
        (
            "new file after a hop out and back",
            lit("hop/new.rs"),
            inside("src/new.rs"),
        ),
        ("two-link loop", lit("la"), OUT),
        ("two-link loop, other end", lit("lb"), OUT),
        ("name under a loop", lit("la/x"), OUT),
        ("names under a loop", lit("lb/x/y"), OUT),
        ("self loop", lit("self"), OUT),
        ("name under a self loop", lit("self/x"), OUT),
        ("loop through dot-dot", lit("loopdir"), OUT),
        ("name under a dot-dot loop", lit("loopdir/x"), OUT),
        ("chain deeper than the kernel limit", lit("l0"), OUT),
        ("file under a deep chain", lit("l0/main.rs"), OUT),
        ("new file under a deep chain", lit("l0/new.rs"), OUT),
        ("short chain", lit("l40/main.rs"), inside("src/main.rs")),
        ("dangling link", lit("dl"), OUT),
        ("new file under a dangling link", lit("dl/new"), OUT),
        ("names under a dangling link", lit("src/../dl/a/b"), OUT),
        ("dangling link to outside", lit("dlo/new"), OUT),
        (
            "link to a file, then names",
            lit("fl/x"),
            inside("src/main.rs/x"),
        ),
        ("link to a file outside, then names", lit("sfl/x"), OUT),
        // The OS would land in `out`; the jail folds first and returns
        // the folded path, which callers must use.
        (
            "dot-dot after a link folds lexically",
            lit("up/../src/main.rs"),
            inside("src/main.rs"),
        ),
        ("dot-dot after a link to the root", lit("up/.."), inside("")),
        (
            "dot-dot after a link, then out",
            lit("up/../../secret.txt"),
            OUT,
        ),
        (
            "link in an unreadable folder",
            lit("locked/esc/passwd"),
            OUT,
        ),
        // ENAMETOOLONG is not "missing", so it is never a new file.
        (
            "lookup failing with ENAMETOOLONG",
            lit(format!("src/{}/x", "a".repeat(300))),
            OUT,
        ),
    ];
    // `f/.` and `f/..` with `f` a file fail with ENOTDIR on Linux, so the
    // link is dangling. macOS accepts them and lands on `f`, still inside.
    #[cfg(target_os = "linux")]
    rows.extend([
        (
            "link target using a file as a folder (dot)",
            lit("a/dot"),
            OUT,
        ),
        ("name under it (dot)", lit("a/dot/x"), OUT),
        (
            "link target using a file as a folder (dot-dot)",
            lit("a/dotdot"),
            OUT,
        ),
        ("name under it (dot-dot)", lit("a/dotdot/src"), OUT),
    ]);
    check(&f.top, &f.jail, rows);

    // A root that is a link is its target.
    link(&t.join("ws"), "wslink");
    let jail = Jail::new(&t.join("wslink")).unwrap();
    assert_eq!(jail.root(), t.join("ws"));
    check(
        t,
        &jail,
        vec![
            (
                "through the root link",
                top("wslink/src/main.rs"),
                inside("src/main.rs"),
            ),
            (
                "relative under a linked root",
                lit("src/main.rs"),
                inside("src/main.rs"),
            ),
            ("up from the root link", top("wslink/../secret.txt"), OUT),
            ("the root link itself", top("wslink"), inside("")),
        ],
    );
    // Whoever configures the root decides where it is: a root link that
    // points outside makes the target the jail.
    link(&t.join("out"), "outroot");
    let jail = Jail::new(&t.join("outroot")).unwrap();
    assert_eq!(jail.root(), t.join("out"));
    check(
        t,
        &jail,
        vec![(
            "inside the link target",
            lit("inner/x.txt"),
            inside("inner/x.txt"),
        )],
    );
}

#[cfg(windows)]
#[test]
fn resolve_windows() {
    let f = fx();
    fs::create_dir(f.top.join("longoutsidename")).unwrap();
    fs::write(f.top.join(r"longoutsidename\f"), "x").unwrap();
    let mut rows: Vec<Row> = vec![
        // Volumes and spellings of the root's own volume.
        (
            "verbatim spelling of an inside path",
            lit(r"{root}\src\main.rs"),
            inside(r"src\main.rs"),
        ),
        (
            "plain spelling of an inside path",
            lit(r"{plain}\ws\src\main.rs"),
            inside(r"src\main.rs"),
        ),
        ("UNC share", lit(r"\\localhost\nope\x"), OUT),
        ("verbatim UNC share", lit(r"\\?\UNC\localhost\nope\x"), OUT),
        (
            "admin share by address",
            lit(r"\\127.0.0.1\c$\Windows"),
            OUT,
        ),
        ("admin share by name", lit(r"\\localhost\c$\Windows"), OUT),
        (
            "verbatim admin share",
            lit(r"\\?\UNC\127.0.0.1\c$\Windows"),
            OUT,
        ),
        ("UNC share with slashes", lit("//127.0.0.1/c$/Windows"), OUT),
        // A blackhole address. These rows check only the outcome; the
        // inline table in src/jail.rs guards that no lookup happens.
        ("blackhole UNC share", lit(r"\\10.255.255.1\share\x"), OUT),
        (
            "blackhole verbatim UNC share",
            lit(r"\\?\UNC\10.255.255.1\share\x"),
            OUT,
        ),
        // Device and object namespaces.
        ("device drive", lit(r"\\.\C:\Windows"), OUT),
        ("physical drive", lit(r"\\.\PhysicalDrive0"), OUT),
        ("device pipe", lit(r"\\.\pipe\x"), OUT),
        ("device NUL", lit(r"\\.\NUL"), OUT),
        ("device CON", lit(r"\\.\CON"), OUT),
        (
            "GLOBALROOT device",
            lit(r"\\?\GLOBALROOT\Device\HarddiskVolume1\Windows"),
            OUT,
        ),
        (
            "GLOBALROOT drive",
            lit(r"\\?\GLOBALROOT\??\C:\Windows"),
            OUT,
        ),
        (
            "volume GUID",
            lit(r"\\?\Volume{00000000-0000-0000-0000-000000000000}\x"),
            OUT,
        ),
        ("verbatim pipe", lit(r"\\?\pipe\x"), OUT),
        ("device drive with slashes", lit("//./C:/Windows"), OUT),
        // Drive- and root-relative paths.
        ("drive-relative", lit("C:foo"), BAD),
        ("bare drive", lit("C:"), BAD),
        ("drive-relative dot-dot", lit(r"C:..\secret.txt"), BAD),
        ("lower-case drive-relative", lit("c:src"), BAD),
        ("root-relative", lit(r"\foo"), BAD),
        ("root-relative slash", lit("/foo"), BAD),
        ("root-relative dot-dot", lit(r"\..\x"), BAD),
        ("one letter before a colon is a drive", lit("f:stream"), BAD),
        // Verbatim paths fold `..` too, and `/` is no separator there.
        (
            "verbatim dot-dot at the drive",
            lit(r"\\?\C:\..\Windows"),
            OUT,
        ),
        (
            "verbatim dot-dots at the drive",
            lit(r"\\?\C:\..\..\.."),
            OUT,
        ),
        ("verbatim root then up", lit(r"{root}\..\secret.txt"), OUT),
        (
            "verbatim root, down, up",
            lit(r"{root}\src\..\..\..\secret.txt"),
            OUT,
        ),
        (
            "verbatim system folder",
            lit(r"\\?\C:\Windows\System32"),
            OUT,
        ),
        (
            "slash inside a verbatim component",
            lit(r"{root}\src/../../secret.txt"),
            BAD,
        ),
        // Win32 drops a trailing dot or space from a segment: `ws.` is ws.
        (
            "trailing dot on the root",
            lit(r"{plain}\ws.\src\main.rs"),
            inside(r"src\main.rs"),
        ),
        (
            "the root with a trailing dot",
            lit(r"{plain}\ws."),
            inside(""),
        ),
        (
            "trailing dot on a file",
            lit(r"{plain}\ws\src\main.rs."),
            inside(r"src\main.rs"),
        ),
        ("trailing dot on a sibling", lit(r"{plain}\ws2."), OUT),
        (
            "file under a sibling with a trailing dot",
            lit(r"{plain}\ws2.\f"),
            OUT,
        ),
        (
            "trailing dot then up",
            lit(r"{plain}\ws.\..\secret.txt"),
            OUT,
        ),
        (
            "trailing space then up",
            lit(r"{plain}\ws \..\secret.txt"),
            OUT,
        ),
        (
            "secret with a trailing space",
            lit(r"{plain}\secret.txt "),
            OUT,
        ),
        (
            "secret with a trailing dot",
            lit(r"{plain}\secret.txt."),
            OUT,
        ),
        // Relative names go under the verbatim root: taken literally.
        ("relative trailing dot", lit("src."), inside("src.")),
        ("relative trailing space", lit("src "), inside("src ")),
        ("three dots", lit("..."), inside("...")),
        ("three dots folder", lit(r"...\x"), inside(r"...\x")),
        // Alternate data streams stay on the file they name.
        (
            "stream on an inside file",
            lit(r"src\main.rs:evil"),
            Want::Accepted,
        ),
        (
            "typed stream on an inside file",
            lit(r"src\main.rs:evil:$DATA"),
            Want::Accepted,
        ),
        (
            "default stream on an inside file",
            lit(r"src\main.rs::$DATA"),
            Want::Accepted,
        ),
        ("stream on an outside file", lit(r"..\secret.txt:x"), OUT),
        (
            "default stream on an outside file",
            lit(r"..\secret.txt::$DATA"),
            OUT,
        ),
        (
            "absolute stream outside",
            lit(r"{plain}\secret.txt::$DATA"),
            OUT,
        ),
        ("stream on a sibling folder", lit(r"{plain}\ws2:x"), OUT),
        // Both separators separate.
        ("mixed separators up", lit(r"src/..\..\secret.txt"), OUT),
        (
            "mixed separators up, other order",
            lit(r"src\../../secret.txt"),
            OUT,
        ),
        (
            "mixed separators, absolute",
            lit(r"{plain}/ws\src/../../secret.txt"),
            OUT,
        ),
        (
            "mixed separators inside",
            lit(r"src/.\main.rs"),
            inside(r"src\main.rs"),
        ),
        // 8.3 short names resolve to the real folder (or are missing
        // when 8.3 names are off): never inside.
        ("short name outside, plain", lit(r"{plain}\LONGOU~1\f"), OUT),
        ("short name outside, verbatim", top(r"LONGOU~1\f"), OUT),
        ("short name by dot-dot", lit(r"..\LONGOU~1\f"), OUT),
    ];
    // Reserved device names are literal under the verbatim root.
    for p in ["CON", "NUL", "COM1", "LPT1", "AUX", "nul.txt", r"src\PRN"] {
        rows.push(("reserved name", lit(p), inside(p)));
    }
    check(&f.top, &f.jail, rows);

    // A short spelling of the root itself is inside.
    let root_long = f.top.join("rootlongname");
    fs::create_dir(&root_long).unwrap();
    let jail = Jail::new(&root_long).unwrap();
    if fs::metadata(f.top.join("ROOTLO~1")).is_ok() {
        check(
            &f.top,
            &jail,
            vec![(
                "short spelling of the root",
                lit(r"{plain}\ROOTLO~1\new.txt"),
                inside("new.txt"),
            )],
        );
    }
}

#[cfg(windows)]
#[test]
fn resolve_through_junctions() {
    let f = fx();
    let at = |p: &str| PathBuf::from(plain(&f.top.join(p)));
    junction::create(at("out"), at(r"ws\j")).unwrap();
    junction::create(at("ws2"), at(r"ws\src\jd")).unwrap();
    junction::create(at(r"ws\src"), at(r"ws\ji")).unwrap();
    let mut rows: Vec<Row> = vec![
        ("junction to outside", lit("j"), OUT),
        (
            "file under a junction to outside",
            lit(r"j\inner\x.txt"),
            OUT,
        ),
        (
            "new file under a junction to outside",
            lit(r"j\new.txt"),
            OUT,
        ),
        ("intermediate junction to a sibling", lit(r"src\jd\f"), OUT),
        (
            "absolute spelling through a junction",
            top(r"ws\j\inner\x.txt"),
            OUT,
        ),
        (
            "junction inside",
            lit(r"ji\main.rs"),
            inside(r"src\main.rs"),
        ),
    ];
    // Symlinks need a privilege CI runners may lack.
    let symlinks = std::os::windows::fs::symlink_dir(f.top.join("out"), f.top.join(r"ws\sl"))
        .is_ok()
        && std::os::windows::fs::symlink_file(f.top.join("secret.txt"), f.top.join(r"ws\sf"))
            .is_ok();
    if symlinks {
        rows.push(("symlink to an outside folder", lit(r"sl\inner\x.txt"), OUT));
        rows.push(("symlink to an outside file", lit("sf"), OUT));
    }
    check(&f.top, &f.jail, rows);
}

#[test]
fn jail_new() {
    let f = fx();
    for (name, root) in [
        ("missing root", f.top.join("nope")),
        ("root that is a file", f.top.join("secret.txt")),
    ] {
        let got = Jail::new(&root);
        assert!(matches!(got, Err(JailError::Root(_))), "{name}: {got:?}");
    }
}

#[test]
fn every_error_has_a_stable_code() {
    for (err, code) in [
        (JailError::Root("r".into()), "h7/jail_root"),
        (JailError::Outside("o".into()), "h7/path_outside_workspace"),
        (JailError::BadPath("b".into()), "h7/bad_path"),
    ] {
        assert_eq!(err.code(), code, "{err:?}");
    }
}

#[test]
fn messages_escape_control_characters() {
    let msg = JailError::Outside("a\nb\x1b[31m".into()).to_string();
    assert!(!msg.contains('\n') && !msg.contains('\x1b'), "{msg:?}");
}
