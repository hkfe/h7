//! Property tests for `Jail::resolve`. Each case builds a random tree of
//! folders, files and symlinks (pointing inside and outside the root, at
//! missing names and at each other) and throws random paths at it.
//!
//! Invariants: `Ok(p)` means `p` is under the root and the deepest
//! existing ancestor of `p` canonicalizes under the root; the jail agrees
//! with an independent reference model that walks one component at a
//! time, following links with a loop bound; no input panics.
//!
//! Layer 1 runs the hostile-input property at a low case count;
//! `PROPTEST_CASES` raises it (the nightly job sets 20000). The tree
//! model builds a real filesystem per case, so it is nightly only.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

use h7_warden::{Jail, JailError};
use proptest::prelude::*;

/// `PROPTEST_CASES` when set, else `n`.
fn cases(n: u32) -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(n)
}

/// The deepest ancestor of `p` (itself included) that exists, following
/// links, canonicalized.
fn deepest_existing_canonical(p: &Path) -> Option<PathBuf> {
    let mut cur = p.to_path_buf();
    loop {
        if let Ok(c) = std::fs::canonicalize(&cur) {
            return Some(c);
        }
        if !cur.pop() {
            return None;
        }
    }
}

#[track_caller]
fn check_ok_invariant(jail: &Jail, input: &Path, got: &Result<PathBuf, JailError>) {
    if let Ok(p) = got {
        assert!(p.starts_with(jail.root()), "{input:?} -> {p:?}");
        let real = deepest_existing_canonical(p).expect("the root exists");
        assert!(
            real.starts_with(jail.root()),
            "{input:?} -> {p:?}, real ancestor {real:?}"
        );
    }
}

// ------------------------------------------------ any input, no panics

fn hostile_char() -> impl Strategy<Value = char> {
    prop_oneof![
        4 => prop::sample::select(vec!['a', 'b', '.', '/', '\\', ':', '~', '$', ' ']),
        1 => prop::sample::select(vec![
            '?', '\0', '*', '"', '<', '>', '|', '\u{FF0E}', '\u{2024}', '\u{202E}',
            '\u{200D}', '\u{FEFF}', '\u{e9}', '\u{301}', 'C', '1',
        ]),
        1 => any::<char>(),
    ]
}

fn hostile_prefix() -> impl Strategy<Value = String> {
    prop::sample::select(vec![
        "",
        "",
        "",
        "/",
        "//",
        r"\\?\",
        r"\\.\",
        r"\\?\UNC\",
        r"\\?\GLOBALROOT\",
        r"\\",
        "C:",
        r"C:\",
        "C:/",
        r"\\?\C:\",
        "~/",
        "../",
        "./",
    ])
    .prop_map(str::to_string)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases(32)))]

    #[test]
    fn no_input_panics_and_ok_stays_inside(
        prefix in hostile_prefix(),
        body in prop::collection::vec(hostile_char(), 0..64),
    ) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("ws/src")).unwrap();
        std::fs::write(dir.path().join("secret"), "x").unwrap();
        let jail = Jail::new(&dir.path().join("ws")).unwrap();
        let input: String = prefix + &body.into_iter().collect::<String>();
        let got = jail.resolve(Path::new(&input));
        check_ok_invariant(&jail, Path::new(&input), &got);
        prop_assert_eq!(jail.contains(Path::new(&input)), got.is_ok());
        if let Err(e) = &got {
            let code = e.code();
            prop_assert!(code.starts_with("h7/"));
            let _ = e.to_string();
        }
    }
}

// ------------------------------------------ random trees (linux links)

/// The model follows Linux path walking (`f/.` with `f` a file is
/// ENOTDIR), so the tree property runs on Linux only.
#[cfg(target_os = "linux")]
mod trees {
    use super::*;
    use std::collections::VecDeque;
    use std::fs;
    use std::io::ErrorKind;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::symlink;
    use std::path::Component;

    const NAMES: &[&str] = &["a", "b", "ws", "ws2", "out", "f"];
    const LINKS: &[&str] = &["l0", "l1", "l2", "l3"];
    const MAX_LINKS: u32 = 40;

    #[derive(Debug, Clone)]
    enum Target {
        /// Absolute path of node `i` (mod the node count).
        Node(usize),
        /// Absolute path of node `i` plus a name that may not exist.
        NodeJoin(usize, &'static str),
        /// A relative target made of segments.
        Rel(Vec<&'static str>),
        /// Absolute path of link `j` (chains and loops).
        Link(usize),
    }

    #[derive(Debug, Clone)]
    struct Tree {
        dirs: Vec<(usize, &'static str)>,
        files: Vec<(usize, &'static str)>,
        links: Vec<(usize, &'static str, Target)>,
    }

    #[derive(Debug, Clone)]
    enum Start {
        Relative,
        Root,
        Top,
        Out,
        Slash,
    }

    #[derive(Debug, Clone)]
    struct Input {
        start: Start,
        segs: Vec<&'static str>,
    }

    fn seg() -> impl Strategy<Value = &'static str> {
        prop_oneof![
            2 => Just("."),
            4 => Just(".."),
            5 => prop::sample::select(NAMES),
            4 => prop::sample::select(LINKS),
        ]
    }

    fn target() -> impl Strategy<Value = Target> {
        prop_oneof![
            3 => (0usize..64).prop_map(Target::Node),
            1 => ((0usize..64), prop::sample::select(NAMES)).prop_map(|(i, n)| Target::NodeJoin(i, n)),
            3 => prop::collection::vec(seg(), 0..5).prop_map(Target::Rel),
            2 => (0usize..8).prop_map(Target::Link),
        ]
    }

    fn tree() -> impl Strategy<Value = Tree> {
        (
            prop::collection::vec(((0usize..64), prop::sample::select(NAMES)), 0..8),
            prop::collection::vec(((0usize..64), prop::sample::select(NAMES)), 0..4),
            prop::collection::vec(((0usize..64), prop::sample::select(LINKS), target()), 0..6),
        )
            .prop_map(|(dirs, files, links)| Tree { dirs, files, links })
    }

    fn input() -> impl Strategy<Value = Input> {
        (
            prop_oneof![
                6 => Just(Start::Relative),
                2 => Just(Start::Root),
                1 => Just(Start::Top),
                1 => Just(Start::Out),
                1 => Just(Start::Slash),
            ],
            prop::collection::vec(seg(), 0..8),
        )
            .prop_map(|(start, segs)| Input { start, segs })
    }

    /// Builds the tree under a fresh tempdir. Returns the dir guard, the
    /// node paths (folders and files) and the link paths.
    fn build(t: &Tree) -> (tempfile::TempDir, Vec<PathBuf>, Vec<PathBuf>) {
        let dir = tempfile::tempdir().unwrap();
        let top = fs::canonicalize(dir.path()).unwrap();
        let mut folders = vec![top.clone()];
        for n in ["ws", "ws2", "out"] {
            fs::create_dir(top.join(n)).unwrap();
            folders.push(top.join(n));
        }
        for (parent, name) in &t.dirs {
            let p = folders[parent % folders.len()].join(name);
            if fs::create_dir(&p).is_ok() {
                folders.push(p);
            }
        }
        let mut nodes = folders.clone();
        for (parent, name) in &t.files {
            let p = folders[parent % folders.len()].join(name);
            if fs::write(&p, "x").is_ok() {
                nodes.push(p);
            }
        }
        // Link paths first, so targets can name links made later.
        let link_paths: Vec<PathBuf> = t
            .links
            .iter()
            .map(|(parent, name, _)| folders[parent % folders.len()].join(name))
            .collect();
        let mut made = Vec::new();
        for ((_, _, target), at) in t.links.iter().zip(&link_paths) {
            let to: PathBuf = match target {
                Target::Node(i) => nodes[i % nodes.len()].clone(),
                Target::NodeJoin(i, n) => nodes[i % nodes.len()].join(n),
                Target::Rel(segs) => segs.iter().collect(),
                Target::Link(j) => link_paths[j % link_paths.len()].clone(),
            };
            let to = if to.as_os_str().is_empty() {
                PathBuf::from(".")
            } else {
                to
            };
            if symlink(&to, at).is_ok() {
                made.push(at.clone());
            }
        }
        (dir, folders, made)
    }

    fn spell(input: &Input, folders: &[PathBuf]) -> PathBuf {
        let mut p = match input.start {
            Start::Relative => PathBuf::new(),
            Start::Root => folders[1].clone(),
            Start::Top => folders[0].clone(),
            Start::Out => folders[3].clone(),
            Start::Slash => PathBuf::from("/"),
        };
        for s in &input.segs {
            p.push(s);
        }
        p
    }

    /// The reference model: `None` refused, `Some(p)` the real path.
    ///
    /// Documented semantics: `..` in the input folds lexically (never
    /// above `/`); then components are walked from `/`. A link is
    /// followed (its own `..` physically) within a total bound; any
    /// missing or non-folder name reached while following a link refuses
    /// (canonicalize fails on a dangling link); the first missing input
    /// name starts a literal tail; any other lookup error refuses.
    fn model(root: &Path, input: &Path) -> Option<PathBuf> {
        let joined = if input.is_absolute() {
            input.to_path_buf()
        } else {
            root.join(input)
        };
        let mut lexical: Vec<std::ffi::OsString> = Vec::new();
        for c in joined.components() {
            match c {
                Component::RootDir | Component::CurDir => {}
                Component::ParentDir => {
                    lexical.pop()?;
                }
                Component::Normal(n) => lexical.push(n.to_os_string()),
                Component::Prefix(_) => return None,
            }
        }
        // (name, came from a link target)
        let mut todo: VecDeque<(std::ffi::OsString, bool)> =
            lexical.into_iter().map(|n| (n, false)).collect();
        let mut cur = PathBuf::from("/");
        let mut follows = 0u32;
        let mut tail = false;
        while let Some((name, from_link)) = todo.pop_front() {
            if tail {
                cur.push(&name);
                continue;
            }
            if name == ".." {
                cur.pop();
                continue;
            }
            if name == "." {
                // Only link targets keep `.`; the folder check for it is
                // done when the name before it was a file.
                continue;
            }
            let cand = cur.join(&name);
            match fs::symlink_metadata(&cand) {
                Ok(md) if md.file_type().is_symlink() => {
                    follows += 1;
                    if follows > MAX_LINKS {
                        return None;
                    }
                    let to = fs::read_link(&cand).ok()?;
                    if to.is_absolute() {
                        cur = PathBuf::from("/");
                    }
                    // Split the raw bytes: `Path::components` drops a
                    // `.` after a name, but the kernel does not (`f/.`
                    // with `f` a file is ENOTDIR).
                    let front: Vec<(std::ffi::OsString, bool)> = to
                        .as_os_str()
                        .as_bytes()
                        .split(|b| *b == b'/')
                        .filter(|s| !s.is_empty())
                        .map(|s| (std::ffi::OsStr::from_bytes(s).to_os_string(), true))
                        .collect();
                    for item in front.into_iter().rev() {
                        todo.push_front(item);
                    }
                }
                Ok(md) => {
                    // A file followed by more names: they cannot exist.
                    if !md.is_dir() && !todo.is_empty() {
                        if todo.iter().any(|(_, l)| *l) {
                            return None;
                        }
                        cur = cand;
                        tail = true;
                        continue;
                    }
                    cur = cand;
                }
                Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                    if from_link {
                        return None;
                    }
                    cur = cand;
                    tail = true;
                }
                Err(_) => return None,
            }
        }
        Some(cur)
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(cases(32)))]

        #[test]
        #[ignore = "nightly"]
        fn the_jail_agrees_with_the_reference_model(
            t in tree(),
            inputs in prop::collection::vec(input(), 1..12),
        ) {
            let (_dir, folders, links) = build(&t);
            let jail = Jail::new(&folders[1]).unwrap();
            let root = jail.root().to_path_buf();
            let mut extra: Vec<PathBuf> = links.iter().map(|l| l.join("x")).collect();
            extra.extend(links.iter().cloned());
            let all = inputs
                .iter()
                .map(|i| spell(i, &folders))
                .chain(extra);
            for p in all {
                let got = jail.resolve(&p);
                check_ok_invariant(&jail, &p, &got);
                let want = model(&root, &p);
                let want_inside = want.as_ref().filter(|w| w.starts_with(&root));
                match (&got, want_inside) {
                    (Ok(g), Some(w)) => prop_assert_eq!(g, w, "input {:?}", p),
                    (Err(JailError::Outside(_)), None) => {}
                    _ => prop_assert!(
                        false,
                        "input {:?}: jail {:?}, model {:?} (tree {:?})",
                        p, got, want, t
                    ),
                }
            }
        }
    }
}
