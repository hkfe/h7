#![allow(clippy::unwrap_used)]

use super::*;

/// A plugin folder in the fixed layout (spec 13.1), with `\n` line ends
/// written as `eol`.
fn plugin(parent: &Path, name: &str, eol: &str) -> PathBuf {
    let dir = parent.join(name);
    let write = |rel: &str, text: &str| {
        let path = dir.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text.replace('\n', eol)).unwrap();
    };
    write(
        "plugin.toml",
        &format!(
            "schema = 2\nname = \"{name}\"\nversion = \"1.2.0\"\n\
             description = \"a test plugin\"\nauthors = [\"test\"]\nkeywords = [\"git\"]\n\
             [h7]\napi = \"^1\"\nmin = \"0.5.0\"\n[dependencies]\ngroups = \"^1.0\"\n"
        ),
    );
    write("src/init.luau", "--!strict\nlocal m = require(\"./m\")\n");
    write("src/m.luau", "--!strict\nreturn {}\n");
    write("tests/init.spec.luau", "--!strict\n");
    write("tests/snapshots/one.txt", "a\nb\n");
    write("README.md", "# hello\n");
    write("CHANGELOG.md", "## 1.2.0\n");
    fs::create_dir_all(dir.join("assets")).unwrap();
    fs::write(
        dir.join("assets/shot.png"),
        b"\x89PNG\r\n\x1a\nnot\r\nchanged",
    )
    .unwrap();
    dir
}

#[test]
fn the_same_files_pack_to_the_same_hash() {
    let temp = tempfile::tempdir().unwrap();
    let a = pack_dir(&plugin(&temp.path().join("a"), "hello", "\n")).unwrap();
    let b = pack_dir(&plugin(&temp.path().join("b"), "hello", "\n")).unwrap();
    assert_eq!(a.sha256, b.sha256);
    assert_eq!(a.build, b.build);
    assert_eq!(a.sha256, keys::to_hex(&Sha256::digest(&a.build)));
    assert_eq!(a.file_name(), format!("{}.tar.gz", a.sha256));
    // Pinned: a change to the tar or gzip writer that moves a hash shows
    // here, and every platform's CI must agree on it.
    assert_eq!(
        a.sha256,
        "49ef0c61c2c700d5a263f55e7a2f8ad6f82a34aa85c03924d9af915b77a5b91c"
    );
}

#[test]
fn line_ends_tool_files_and_times_do_not_change_the_hash() {
    let temp = tempfile::tempdir().unwrap();
    let lf = pack_dir(&plugin(&temp.path().join("a"), "hello", "\n")).unwrap();
    let crlf_dir = plugin(&temp.path().join("b"), "hello", "\r\n");
    for tool in [".luaurc", ".gitignore", ".stylua.toml", "selene.toml"] {
        fs::write(crlf_dir.join(tool), "x").unwrap();
    }
    fs::create_dir_all(crlf_dir.join(".vscode")).unwrap();
    fs::write(crlf_dir.join(".vscode/settings.json"), "{}").unwrap();
    fs::write(crlf_dir.join("README.md"), "# hello\r\n").unwrap();
    let crlf = pack_dir(&crlf_dir).unwrap();
    assert_eq!(lf.sha256, crlf.sha256);
    // A screenshot keeps its bytes.
    let shot = crlf
        .files
        .iter()
        .find(|(p, _)| p == "assets/shot.png")
        .unwrap();
    assert_eq!(shot.1, b"\x89PNG\r\n\x1a\nnot\r\nchanged");
}

#[test]
fn a_plugin_kept_in_its_own_repo_packs_to_the_same_hash() {
    let temp = tempfile::tempdir().unwrap();
    let plain = pack_dir(&plugin(&temp.path().join("a"), "hello", "\n")).unwrap();
    let dir = plugin(&temp.path().join("b"), "hello", "\n");
    for (rel, text) in [
        (".git/HEAD", "ref: refs/heads/main\n"),
        (".git/objects/ab/cdef", "x"),
        (".github/workflows/ci.yml", "on: push\n"),
        (".h7-types/h7.d.luau", "export type X = {}\n"),
        ("types/plugin.d.luau", "export type Y = never\n"),
        ("types/h7.d.luau", "export type X = {}\n"),
    ] {
        fs::create_dir_all(dir.join(rel).parent().unwrap()).unwrap();
        fs::write(dir.join(rel), text).unwrap();
    }
    assert_eq!(pack_dir(&dir).unwrap().sha256, plain.sha256);
    // In a worktree `.git` is a file.
    let worktree = plugin(&temp.path().join("c"), "hello", "\n");
    fs::write(worktree.join(".git"), "gitdir: ../.git/worktrees/c\n").unwrap();
    let packed = pack_dir(&worktree).unwrap();
    assert_eq!(
        packed.sha256,
        "49ef0c61c2c700d5a263f55e7a2f8ad6f82a34aa85c03924d9af915b77a5b91c"
    );
}

/// devtools/qa/fixtures/signed-index/packed holds what this packer makes of the
/// fixture's plugins/ folders, so `devtools/plugins/sign_plugin.py` is tested on
/// real builds, and the 0.6 packer makes the 0.5 packer's bytes.
/// `H7_REGEN_SIGNED_INDEX=1` rewrites them; then run
/// `python devtools/plugins/tests/test_sign_plugin.py regen`.
#[test]
fn the_signed_index_fixture_holds_this_packers_builds() {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../devtools/qa/fixtures/signed-index");
    let regen = std::env::var_os("H7_REGEN_SIGNED_INDEX").is_some();
    let plugins = entries(&fixture.join("plugins")).unwrap();
    assert_eq!(plugins.len(), 3);
    for (name, _) in plugins {
        let (_, build) = pack_files(&fixture.join("plugins").join(&name)).unwrap();
        let file = format!("{}.tar.gz", keys::to_hex(&Sha256::digest(&build)));
        let builds = fixture.join("packed").join(&name).join("builds");
        if regen {
            let _ = fs::remove_dir_all(&builds);
            fs::create_dir_all(&builds).unwrap();
            fs::write(builds.join(&file), &build).unwrap();
        }
        let held: Vec<String> = (entries(&builds).unwrap().into_iter())
            .map(|(n, _)| n)
            .collect();
        let stale = "is stale: run this test with H7_REGEN_SIGNED_INDEX=1, \
                     then python devtools/plugins/tests/test_sign_plugin.py regen";
        assert_eq!(held, std::slice::from_ref(&file), "packed/{name} {stale}");
        assert!(
            fs::read(builds.join(&file)).unwrap() == build,
            "packed/{name}/builds/{file} {stale}"
        );
    }
}

#[test]
fn the_build_holds_the_layout_by_path_and_unpacks_as_packed() {
    let temp = tempfile::tempdir().unwrap();
    let packed = pack_dir(&plugin(temp.path(), "hello", "\n")).unwrap();
    let paths: Vec<&str> = packed.files.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(
        paths,
        [
            "CHANGELOG.md",
            "README.md",
            "assets/shot.png",
            "plugin.toml",
            "src/init.luau",
            "src/m.luau",
            "tests/init.spec.luau",
            "tests/snapshots/one.txt",
        ]
    );
    assert_eq!(tarball::unpack(&packed.build).unwrap(), packed.files);
    assert_eq!(packed.name, "hello");
    assert_eq!(packed.version, semver::Version::new(1, 2, 0));
}

#[test]
fn a_folder_off_the_layout_is_refused_with_every_reason() {
    let temp = tempfile::tempdir().unwrap();
    let dir = plugin(temp.path(), "hello", "\n");
    fs::write(dir.join("notes.txt"), "x").unwrap();
    fs::create_dir_all(dir.join("src/deep")).unwrap();
    fs::write(dir.join("tests/helper.luau"), "x").unwrap();
    fs::write(dir.join("assets/shot.jpg"), "x").unwrap();
    fs::write(
        dir.join("assets/big.gif"),
        vec![0u8; (ASSET_BYTES + 1) as usize],
    )
    .unwrap();
    fs::remove_file(dir.join("CHANGELOG.md")).unwrap();
    let err = pack_dir(&dir).unwrap_err().to_string();
    for part in [
        "notes.txt is not part of a plugin folder",
        "src/deep: src/ holds only .luau files",
        "tests/helper.luau",
        "assets/shot.jpg",
        "assets/big.gif is over 2 MiB",
        "CHANGELOG.md is missing",
    ] {
        assert!(err.contains(part), "{part}: {err}");
    }
}

#[test]
fn text_captures_in_assets_are_packed_with_lf_and_count_toward_the_total() {
    let temp = tempfile::tempdir().unwrap();
    let dir = plugin(temp.path(), "hello", "\n");
    // `h7 plugin play --record` writes a text capture beside the GIF
    // (spec 15.3).
    fs::write(dir.join("assets/shot.txt"), "> hi\r\nok\r\n").unwrap();
    let packed = pack_dir(&dir).unwrap();
    let capture = (packed.files.iter())
        .find(|(p, _)| p == "assets/shot.txt")
        .unwrap();
    assert_eq!(capture.1, b"> hi\nok\n");

    let big = ASSET_BYTES as usize;
    for shot in ["a.png", "b.png", "c.gif", "d.gif"] {
        fs::write(dir.join("assets").join(shot), vec![0u8; big / 2]).unwrap();
    }
    fs::write(dir.join("assets/shot.txt"), vec![b'x'; big + 1]).unwrap();
    let err = pack_dir(&dir).unwrap_err().to_string();
    assert!(err.contains("assets/shot.txt is over 2 MiB"), "{err}");
    fs::write(dir.join("assets/shot.txt"), vec![b'x'; big]).unwrap();
    for shot in ["a.png", "b.png", "c.gif"] {
        fs::write(dir.join("assets").join(shot), vec![0u8; big]).unwrap();
    }
    let err = pack_dir(&dir).unwrap_err().to_string();
    assert!(err.contains("assets/ is over 8 MiB in all"), "{err}");
}

#[test]
fn the_old_layout_and_a_folder_without_specs_are_refused() {
    let temp = tempfile::tempdir().unwrap();
    let dir = plugin(temp.path(), "hello", "\n");
    fs::rename(dir.join("src/init.luau"), dir.join("init.luau")).unwrap();
    fs::remove_dir_all(dir.join("tests")).unwrap();
    let err = pack_dir(&dir).unwrap_err().to_string();
    assert!(err.contains("init.luau is in the folder's root"), "{err}");
    assert!(err.contains("at least one *.spec.luau"), "{err}");
    assert!(!err.contains("src/init.luau is missing"), "{err}");
}

#[test]
fn a_manifest_with_errors_is_not_packed() {
    let temp = tempfile::tempdir().unwrap();
    // The folder's name is not the manifest's.
    let dir = plugin(temp.path(), "hello", "\n");
    let other = temp.path().join("other");
    fs::rename(&dir, &other).unwrap();
    let err = pack_dir(&other).unwrap_err().to_string();
    assert!(err.contains("has problems that stop it"), "{err}");
}

#[test]
fn a_dry_run_writes_the_index_and_the_build_beside_it() {
    let temp = tempfile::tempdir().unwrap();
    let packed = pack_dir(&plugin(temp.path(), "hello", "\n")).unwrap();
    let out = temp.path().join("out");
    dry_run(&packed, &out).unwrap();
    let bytes = fs::read(out.join("marketplace.json")).unwrap();
    let read = index::Index::parse(&bytes).unwrap();
    let plugin = &read.plugins["hello"];
    assert_eq!(plugin.description, "a test plugin");
    assert_eq!(plugin.categories, ["git"]);
    let build = &plugin.versions[&semver::Version::new(1, 2, 0)];
    assert_eq!(build.sha256, packed.sha256);
    assert_eq!(build.tier, keys::Tier::Community);
    assert_eq!(build.signature, "");
    assert_eq!(build.h7.to_string(), ">=0.5.0");
    assert_eq!(build.dependencies["groups"].to_string(), "^1.0");
    let file = fs::read(out.join("builds").join(packed.file_name())).unwrap();
    assert_eq!(keys::to_hex(&Sha256::digest(&file)), packed.sha256);
    // Nothing else is written.
    let mut names: Vec<String> = (fs::read_dir(&out).unwrap())
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["builds", "marketplace.json"]);
}

#[test]
fn os_files_at_any_level_do_not_change_the_hash() {
    let temp = tempfile::tempdir().unwrap();
    let dir = plugin(&temp.path().join("a"), "hello", "\n");
    for folder in ["", "src/", "tests/", "tests/snapshots/", "assets/"] {
        for os in [".DS_Store", "Thumbs.db", "desktop.ini"] {
            fs::write(dir.join(format!("{folder}{os}")), "junk").unwrap();
        }
    }
    let packed = pack_dir(&dir).unwrap();
    assert_eq!(
        packed.sha256,
        "49ef0c61c2c700d5a263f55e7a2f8ad6f82a34aa85c03924d9af915b77a5b91c"
    );
}

#[test]
fn a_default_build_never_lands_in_a_git_work_tree() {
    let temp = tempfile::tempdir().unwrap();
    // A plugin in its own folder: run inside it, the build goes beside it.
    let own = plugin(&temp.path().join("own"), "hello", "\n");
    assert_eq!(default_out_from(&own, &own), temp.path().join("own"));
    // From elsewhere, it goes there.
    let other = temp.path().join("other");
    fs::create_dir_all(&other).unwrap();
    assert_eq!(default_out_from(&other, &own), other);
    // In plugins/ of a checkout, it goes to the temp folder, so the
    // checkout stays clean for publish.
    let checkout = temp.path().join("h7");
    fs::create_dir_all(checkout.join(".git")).unwrap();
    let inside = plugin(&checkout.join("plugins"), "hello", "\n");
    let out = std::env::temp_dir().join("h7-pack");
    assert_eq!(default_out_from(&inside, &inside), out);
    assert_eq!(default_out_from(&checkout, &inside), out);
}

#[test]
fn presets_and_model_lists_are_packed_and_only_as_toml() {
    let temp = tempfile::tempdir().unwrap();
    let dir = plugin(temp.path(), "hello", "\n");
    fs::create_dir_all(dir.join("backends")).unwrap();
    fs::create_dir_all(dir.join("models")).unwrap();
    fs::write(dir.join("backends/kiro.toml"), "[backend]\r\n").unwrap();
    fs::write(dir.join("models/kiro.toml"), "[[models]]\n").unwrap();
    // Only what is packed is tested here; manifest_check tests what a
    // preset or model list holds.
    let found = layout(&dir).unwrap();
    for path in ["backends/kiro.toml", "models/kiro.toml"] {
        assert!(found.iter().any(|p| p == path), "{path}");
    }
    fs::write(dir.join("backends/run.luau"), "x").unwrap();
    let err = layout(&dir).unwrap_err().to_string();
    assert!(
        err.contains("backends/run.luau: backends/ holds only .toml files"),
        "{err}"
    );
}
