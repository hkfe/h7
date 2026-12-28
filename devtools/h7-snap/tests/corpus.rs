//! The shared corpus: each file reads and writes back byte for byte (the
//! TUI's writer must produce the same bytes), draws, and the CLI compares
//! folders of them.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use h7_snap::grid::{parse, write};
use h7_snap::render::{Fonts, RenderOpts, encode_png, render};
use sha2::{Digest, Sha256};

fn corpus() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "snap"))
        .collect();
    files.sort();
    assert!(files.len() >= 4, "{files:?}");
    files
}

#[test]
fn every_corpus_file_round_trips() {
    for path in corpus() {
        let text = fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
        let grid = parse(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert_eq!(write(&grid), text, "{}", path.display());
    }
}

/// A picture is the same bytes on every OS and every run.
#[test]
fn pictures_are_stable() {
    let fonts = Fonts::bundled().unwrap();
    let mut hashes = Vec::new();
    for path in corpus() {
        let text = fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
        let grid = parse(&text).unwrap();
        let (a, _) = render(&grid, &fonts, &RenderOpts::default());
        let (b, _) = render(&grid, &fonts, &RenderOpts::default());
        assert_eq!(a, b);
        let png = encode_png(&a).unwrap();
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        hashes.push(format!("{name} {:x}", Sha256::digest(&png)));
    }
    let pinned = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/png.sha256"))
        .unwrap()
        .replace("\r\n", "\n");
    let got = hashes.join("\n") + "\n";
    assert_eq!(
        got, pinned,
        "the pictures changed: if the renderer changed on purpose, put this in tests/png.sha256"
    );
}

fn h7_snap(args: &[&str]) -> (i32, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_h7-snap"))
        .args(args)
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

#[test]
fn check_and_report_find_the_change() {
    let temp = tempfile::tempdir().unwrap();
    let (base, head, out) = (
        temp.path().join("base"),
        temp.path().join("head"),
        temp.path().join("out"),
    );
    fs::create_dir_all(&base).unwrap();
    fs::create_dir_all(&head).unwrap();
    for path in corpus() {
        let name = path.file_name().unwrap();
        fs::copy(&path, base.join(name)).unwrap();
        fs::copy(&path, head.join(name)).unwrap();
    }
    let s = |p: &Path| p.to_str().unwrap().to_string();
    let (code, text) = h7_snap(&["check", "--baseline", &s(&base), "--current", &s(&head)]);
    assert_eq!(code, 0, "{text}");

    // A frame taken on the way is `<scene>.<label>.snap` and holds its scene.
    let wide = fs::read_to_string(base.join("wide.snap")).unwrap();
    fs::write(base.join("wide.early.snap"), &wide).unwrap();
    fs::write(head.join("wide.early.snap"), &wide).unwrap();
    let (code, text) = h7_snap(&["check", "--baseline", &s(&base), "--current", &s(&head)]);
    assert_eq!(code, 0, "{text}");
    fs::write(head.join("wide.early_one.snap"), &wide).unwrap();
    let (code, _) = h7_snap(&["check", "--baseline", &s(&base), "--current", &s(&head)]);
    assert_ne!(code, 0, "a label is a scene name too");
    fs::remove_file(head.join("wide.early_one.snap")).unwrap();
    fs::remove_file(base.join("wide.early.snap")).unwrap();
    fs::remove_file(head.join("wide.early.snap")).unwrap();

    // "ready" becomes "READY"; "basic" is gone from one side, a new scene added.
    let basic = fs::read_to_string(base.join("basic.snap")).unwrap();
    fs::write(
        head.join("basic.snap"),
        basic.replace("h7 ready", "h7 READY"),
    )
    .unwrap();
    let wide = fs::read_to_string(base.join("wide.snap")).unwrap();
    fs::write(
        head.join("extra.snap"),
        wide.replace("scene wide", "scene extra"),
    )
    .unwrap();
    fs::remove_file(head.join("styles.snap")).unwrap();
    let (code, text) = h7_snap(&["check", "--baseline", &s(&base), "--current", &s(&head)]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("basic: changed"), "{text}");
    assert!(text.contains("1: row 1, cols 4-8 (text)"), "{text}");
    assert!(
        text.contains("- h7 ready") || text.contains("- ready"),
        "{text}"
    );
    assert!(text.contains("extra: added"), "{text}");
    assert!(text.contains("styles: removed"), "{text}");
    assert!(text.contains("mask in baseline masked"), "{text}");

    let (code, text) = h7_snap(&[
        "report",
        "--base",
        &s(&base),
        "--head",
        &s(&head),
        "--out",
        &s(&out),
    ]);
    assert_eq!(code, 0, "{text}");
    let summary: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out.join("summary.json")).unwrap()).unwrap();
    assert_eq!(summary["v"], 1);
    assert_eq!(summary["same"], 2);
    let scenes = summary["scenes"].as_array().unwrap();
    let names: Vec<&str> = scenes.iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["basic", "extra", "styles"]);
    assert_eq!(
        scenes[0]["files"],
        serde_json::json!(["before.png", "after.png", "diff.png"])
    );
    assert_eq!(scenes[1]["files"], serde_json::json!(["after.png"]));
    assert_eq!(scenes[2]["files"], serde_json::json!(["before.png"]));
    for file in ["before.png", "after.png", "diff.png"] {
        let png = fs::read(out.join("basic").join(file)).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    }

    let (code, _) = h7_snap(&[
        "render",
        &s(&base.join("wide.snap")),
        "-o",
        &s(&out.join("w.png")),
    ]);
    assert_eq!(code, 0);
    let (code, _) = h7_snap(&["nonsense"]);
    assert_eq!(code, 2);
}
