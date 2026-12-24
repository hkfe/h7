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
    std::thread::sleep(std::time::Duration::from_millis(20));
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

/// qa/fixtures/signed-index/packed holds what this packer makes of the
/// fixture's plugins/ folders, so `tools/sign_plugin.py` is tested on
/// real builds. `H7_REGEN_SIGNED_INDEX=1` rewrites them; then run
/// `python tools/test_sign_plugin.py regen`. The fixture's plugin.toml is
/// schema 3, which `pack_dir` checks only once H7 reads it (M2.1).
#[test]
fn the_signed_index_fixture_holds_this_packers_builds() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../qa/fixtures/signed-index");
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
                     then python tools/test_sign_plugin.py regen";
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
    let err = pack_dir(&dir).unwrap_err();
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
    let err = pack_dir(&dir).unwrap_err();
    assert!(err.contains("assets/shot.txt is over 2 MiB"), "{err}");
    fs::write(dir.join("assets/shot.txt"), vec![b'x'; big]).unwrap();
    for shot in ["a.png", "b.png", "c.gif"] {
        fs::write(dir.join("assets").join(shot), vec![0u8; big]).unwrap();
    }
    let err = pack_dir(&dir).unwrap_err();
    assert!(err.contains("assets/ is over 8 MiB in all"), "{err}");
}

#[test]
fn the_old_layout_and_a_folder_without_specs_are_refused() {
    let temp = tempfile::tempdir().unwrap();
    let dir = plugin(temp.path(), "hello", "\n");
    fs::rename(dir.join("src/init.luau"), dir.join("init.luau")).unwrap();
    fs::remove_dir_all(dir.join("tests")).unwrap();
    let err = pack_dir(&dir).unwrap_err();
    assert!(err.contains("h7 plugin migrate"), "{err}");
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
    let err = pack_dir(&other).unwrap_err();
    assert!(err.contains("does not check"), "{err}");
}

#[test]
fn a_dry_run_writes_the_index_and_the_build_beside_it() {
    let temp = tempfile::tempdir().unwrap();
    let packed = pack_dir(&plugin(temp.path(), "hello", "\n")).unwrap();
    let out = temp.path().join("out");
    dry_run(&packed, &out).unwrap();
    let bytes = fs::read(out.join("index.json")).unwrap();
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
    assert_eq!(names, ["builds", "index.json"]);
}

#[test]
fn a_publish_opens_a_pull_request_to_staging_from_the_fork() {
    let temp = tempfile::tempdir().unwrap();
    let packed = pack_dir(&plugin(temp.path(), "hello", "\n")).unwrap();
    assert_eq!(branch(&packed), "plugin/hello-1.2.0");
    assert_eq!(
        fork_step().join(" "),
        "gh api --method POST repos/hkfe/h7/forks --jq .full_name"
    );
    let url = push_url("someone/h7-1", "https\n");
    assert_eq!(url, "https://github.com/someone/h7-1");
    assert_eq!(
        push_url("someone/h7-1", "ssh\n"),
        "git@github.com:someone/h7-1.git"
    );
    let (before, after) = steps(&packed, "someone/h7-1", &url);
    let line = |s: &Vec<String>| s.join(" ");
    let before: Vec<String> = before.iter().map(line).collect();
    assert_eq!(
        before,
        [
            "git fetch https://github.com/hkfe/h7 staging",
            "git switch -C plugin/hello-1.2.0 FETCH_HEAD",
            "git rm -r -q --ignore-unmatch -- plugins/hello",
        ]
    );
    let mut add = "git add -f --".to_string();
    for (rel, _) in &packed.files {
        add.push_str(&format!(" plugins/hello/{rel}"));
    }
    assert_eq!(line(&after[0]), add);
    assert!(add.contains(" plugins/hello/assets/shot.png"), "{add}");
    assert_eq!(
        line(&after[1]),
        "git commit -m Plugins: publish hello 1.2.0"
    );
    assert_eq!(
        line(&after[2]),
        "git push --force https://github.com/someone/h7-1 HEAD:refs/heads/plugin/hello-1.2.0"
    );
    let pr = line(&after[3]);
    assert!(
        pr.starts_with(
            "gh pr create --repo hkfe/h7 --base staging --head someone:plugin/hello-1.2.0"
        ),
        "{pr}"
    );
    assert!(pr.contains(&packed.sha256), "{pr}");
    assert_eq!(
        pr_step(&packed, "someone/h7-1").join(" "),
        "gh pr list --repo hkfe/h7 --base staging --head plugin/hello-1.2.0 \
         --json url,headRepositoryOwner \
         --jq .[] | select(.headRepositoryOwner.login == \"someone\") | .url"
    );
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

/// A fake `git` and `gh`: what each call was, and whether the packed
/// files were in place when it ran.
struct Fake {
    status: &'static str,
    fork: &'static str,
    protocol: &'static str,
    /// A step that fails, by its first words.
    fails: Option<&'static str>,
    /// What `gh pr list` prints: the open pull request's URL, or nothing.
    open: &'static str,
    /// What `git rev-parse --show-cdup` prints.
    top: &'static str,
    /// What `git branch --show-current` prints.
    current: &'static str,
    /// What `gh api user --jq .login` prints.
    login: &'static str,
    placed: PathBuf,
    calls: Vec<(String, bool)>,
    /// The folder each call ran in.
    dirs: Vec<PathBuf>,
}

impl Fake {
    fn new(repo: &Path) -> Fake {
        Fake {
            status: "",
            fork: "someone/h7-1\n",
            protocol: "https\n",
            fails: None,
            open: "",
            top: "\n",
            current: "main\n",
            login: "someone\n",
            placed: repo.join("plugins/hello/plugin.toml"),
            calls: Vec::new(),
            dirs: Vec::new(),
        }
    }

    fn lines(&self) -> Vec<String> {
        self.calls.iter().map(|(l, _)| l.clone()).collect()
    }
}

impl Shell for Fake {
    fn run(&mut self, dir: &Path, step: &[String]) -> Result<(), String> {
        let line = step.join(" ");
        self.calls.push((line.clone(), self.placed.exists()));
        self.dirs.push(dir.to_path_buf());
        match self.fails {
            Some(f) if line.starts_with(f) => Err(format!("{line} failed")),
            _ => Ok(()),
        }
    }

    fn output(&mut self, dir: &Path, words: &[String]) -> Result<String, String> {
        let line = words.join(" ");
        self.calls.push((line.clone(), self.placed.exists()));
        self.dirs.push(dir.to_path_buf());
        Ok(match line.as_str() {
            "git rev-parse --show-cdup" => self.top,
            "git branch --show-current" => self.current,
            "git rev-parse HEAD" => "1234abc\n",
            "git status --porcelain" => self.status,
            "gh config get git_protocol -h github.com" => self.protocol,
            "gh api user --jq .login" => self.login,
            _ if words[..3] == ["gh", "pr", "list"] => self.open,
            _ if words[..2] == ["gh", "api"] => self.fork,
            _ => panic!("unexpected {line}"),
        }
        .to_string())
    }
}

#[test]
fn a_publish_runs_its_steps_in_order_with_the_files_placed_between() {
    let temp = tempfile::tempdir().unwrap();
    let packed = pack_dir(&plugin(&temp.path().join("work"), "hello", "\n")).unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let mut fake = Fake::new(&repo);
    fake.protocol = "ssh\n";
    assert_eq!(publish_in(&packed, &repo, &mut fake).unwrap(), None);
    let mut want = vec![
        "git rev-parse --show-cdup".to_string(),
        "git status --porcelain".to_string(),
        fork_step().join(" "),
        "gh config get git_protocol -h github.com".to_string(),
        "git branch --show-current".to_string(),
    ];
    let (before, after) = steps(&packed, "someone/h7-1", "git@github.com:someone/h7-1.git");
    let (create, after) = after.split_last().unwrap();
    want.extend(before.iter().chain(after).map(|s| s.join(" ")));
    want.push(pr_step(&packed, "someone/h7-1").join(" "));
    want.push(create.join(" "));
    assert_eq!(fake.lines(), want);
    // Placed after the old files are cleared, before the commit.
    let placed: Vec<bool> = fake.calls.iter().map(|(_, p)| *p).collect();
    let mut expect = vec![false; 5 + before.len()];
    expect.extend(vec![true; after.len() + 2]);
    assert_eq!(placed, expect);
}

#[test]
fn a_rerun_with_the_pull_request_open_does_not_open_another() {
    let temp = tempfile::tempdir().unwrap();
    let packed = pack_dir(&plugin(&temp.path().join("work"), "hello", "\n")).unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let mut fake = Fake::new(&repo);
    fake.open = "https://github.com/hkfe/h7/pull/9\n";
    let url = publish_in(&packed, &repo, &mut fake).unwrap();
    assert_eq!(url.as_deref(), Some("https://github.com/hkfe/h7/pull/9"));
    let lines = fake.lines();
    assert!(lines.iter().any(|l| l.starts_with("git push --force")));
    assert!(lines.last().unwrap().starts_with("gh pr list"), "{lines:?}");
    assert!(!lines.iter().any(|l| l.starts_with("gh pr create")));
}

#[test]
fn a_failed_commit_says_to_undo_before_running_again() {
    let temp = tempfile::tempdir().unwrap();
    let packed = pack_dir(&plugin(&temp.path().join("work"), "hello", "\n")).unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    for step in ["git add", "git commit"] {
        let mut fake = Fake::new(&repo);
        fake.fails = Some(step);
        let err = publish_in(&packed, &repo, &mut fake).unwrap_err();
        // A rerun would stop at the clean check, so undo comes first.
        assert!(err.contains("with plugins/hello changed"), "{err}");
        assert!(
            err.contains(
                "undo there with:\n  git reset --hard\n  git clean -fd plugins/hello\n  \
                 git checkout main\n  git branch -D plugin/hello-1.2.0\nthen run publish again"
            ),
            "{err}"
        );
        assert!(
            !err.contains("Fix the cause and run publish again"),
            "{err}"
        );
        assert!(fake.lines().last().unwrap().starts_with(step));
    }
}

#[test]
fn a_dirty_checkout_or_no_fork_runs_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let packed = pack_dir(&plugin(&temp.path().join("work"), "hello", "\n")).unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();

    let mut dirty = Fake::new(&repo);
    dirty.status = " M README.md\n";
    let err = publish_in(&packed, &repo, &mut dirty).unwrap_err();
    assert!(err.contains("has changes"), "{err}");
    assert_eq!(
        dirty.lines(),
        ["git rev-parse --show-cdup", "git status --porcelain"]
    );

    let mut no_fork = Fake::new(&repo);
    no_fork.fork = "\n";
    let err = publish_in(&packed, &repo, &mut no_fork).unwrap_err();
    assert!(err.contains("gh auth login"), "{err}");
    assert_eq!(no_fork.lines().len(), 3);
    assert!(!repo.join("plugins").exists());
}

#[test]
fn a_failed_push_says_how_to_retry_or_undo() {
    let temp = tempfile::tempdir().unwrap();
    let packed = pack_dir(&plugin(&temp.path().join("work"), "hello", "\n")).unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let mut fake = Fake::new(&repo);
    fake.fails = Some("git push");
    let err = publish_in(&packed, &repo, &mut fake).unwrap_err();
    assert!(err.contains("git push --force"), "{err}");
    assert!(err.contains("left on plugin/hello-1.2.0"), "{err}");
    assert!(err.contains("Fix the cause and run publish again"), "{err}");
    assert!(err.contains("git branch -D plugin/hello-1.2.0"), "{err}");
    // Nothing runs after the failed step.
    assert!(fake.lines().last().unwrap().starts_with("git push"));
}

#[test]
fn a_repo_given_as_a_subfolder_publishes_from_the_checkout_root() {
    let temp = tempfile::tempdir().unwrap();
    let packed = pack_dir(&plugin(&temp.path().join("work"), "hello", "\n")).unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir_all(repo.join("server")).unwrap();
    let mut fake = Fake::new(&repo);
    fake.top = "../\n";
    fake.fails = Some("git commit");
    let err = publish_in(&packed, &repo.join("server"), &mut fake).unwrap_err();
    assert!(repo.join("plugins/hello/plugin.toml").is_file());
    assert!(!repo.join("server/plugins").exists());
    // Only the root lookup runs in the folder given; every step after it
    // runs in the root, as does the undo.
    assert_eq!(fake.dirs[0], repo.join("server"));
    assert!(fake.dirs[1..].iter().all(|d| d == &repo), "{:?}", fake.dirs);
    assert!(
        err.contains(&format!("the checkout {} is left on", repo.display())),
        "{err}"
    );
}

#[test]
fn a_rerun_undo_goes_back_to_the_commit_not_the_publish_branch() {
    let temp = tempfile::tempdir().unwrap();
    let packed = pack_dir(&plugin(&temp.path().join("work"), "hello", "\n")).unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    // A rerun starts on the publish branch; a detached HEAD has no branch.
    for current in ["plugin/hello-1.2.0\n", "\n"] {
        let mut fake = Fake::new(&repo);
        fake.current = current;
        fake.fails = Some("git push");
        let err = publish_in(&packed, &repo, &mut fake).unwrap_err();
        assert!(
            err.contains(
                "git clean -fd plugins/hello\n  git checkout --detach 1234abc\n  \
                 git branch -D plugin/hello-1.2.0"
            ),
            "{err}"
        );
        assert!(!err.contains("git checkout -\n"), "{err}");
    }
}

/// Runs git in `repo`, with a fixed identity; panics when it fails.
fn git(repo: &Path, args: &[&str]) {
    let mut words = vec![
        "git",
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
        "-c",
        "core.autocrlf=false",
        "-c",
        "commit.gpgsign=false",
    ];
    words.extend(args);
    let words: Vec<String> = words.iter().map(|s| s.to_string()).collect();
    System.output(repo, &words).unwrap();
}

#[test]
fn placing_replaces_the_tracked_files_and_keeps_the_ignored_ones() {
    let temp = tempfile::tempdir().unwrap();
    let packed = pack_dir(&plugin(&temp.path().join("work"), "hello", "\r\n")).unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir_all(repo.join("plugins/hello/src")).unwrap();
    fs::write(repo.join("plugins/hello/src/gone.luau"), "x").unwrap();
    fs::create_dir_all(repo.join("plugins/other")).unwrap();
    fs::write(repo.join("plugins/other/plugin.toml"), "x").unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    // The author's ignored files, as a global gitignore would hide them.
    // `*.png` matches a packed file, which must still be committed.
    fs::write(
        repo.join(".git/info/exclude"),
        ".vscode/\nnotes.md\n*.png\n",
    )
    .unwrap();
    fs::create_dir_all(repo.join("plugins/hello/.vscode")).unwrap();
    fs::write(repo.join("plugins/hello/.vscode/settings.json"), "{}").unwrap();
    fs::write(repo.join("plugins/hello/notes.md"), "mine").unwrap();

    let (before, after) = steps(&packed, "someone/h7-1", "url");
    let rm = before.iter().find(|s| s[..2] == ["git", "rm"]).unwrap();
    System.run(&repo, rm).unwrap();
    place(&packed, &repo).unwrap();
    let add = after.iter().find(|s| s[..2] == ["git", "add"]).unwrap();
    System.run(&repo, add).unwrap();
    let ls = ["git", "ls-files", "--", "plugins/hello"].map(String::from);
    let staged = System.output(&repo, &ls).unwrap();
    let mut staged: Vec<&str> = staged.lines().collect();
    staged.sort_unstable();
    let mut want: Vec<String> = (packed.files.iter())
        .map(|(rel, _)| format!("plugins/hello/{rel}"))
        .collect();
    want.sort_unstable();
    assert_eq!(staged, want);
    assert!(!repo.join("plugins/hello/src/gone.luau").exists());
    assert!(repo.join("plugins/other/plugin.toml").is_file());
    assert!(repo.join("plugins/hello/.vscode/settings.json").is_file());
    assert_eq!(
        fs::read(repo.join("plugins/hello/notes.md")).unwrap(),
        b"mine"
    );
    assert_eq!(
        fs::read(repo.join("plugins/hello/README.md")).unwrap(),
        b"# hello\n"
    );
    // The placed folder packs to the same build CI will make (.vscode is a
    // tool file; the notes would be refused, so they go first).
    fs::remove_file(repo.join("plugins/hello/notes.md")).unwrap();
    assert_eq!(
        pack_dir(&repo.join("plugins/hello")).unwrap().sha256,
        packed.sha256
    );
}

/// A checkout with this repository's registry data and code owners.
fn checkout_with_registry(temp: &Path) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = temp.join("repo");
    for file in [REGISTRY, CODEOWNERS] {
        fs::create_dir_all(repo.join(file).parent().unwrap()).unwrap();
        fs::copy(root.join(file), repo.join(file)).unwrap();
    }
    repo
}

#[test]
fn a_first_publish_adds_the_registry_entry_and_the_code_owner() {
    // On 0.5.0 the pull request held only plugins/<name>/, and the index
    // check refused it: `plugins/hello: not in plugins/registry.toml`.
    let temp = tempfile::tempdir().unwrap();
    let packed = pack_dir(&plugin(&temp.path().join("work"), "hello", "\n")).unwrap();
    let repo = checkout_with_registry(temp.path());
    let registry_before = fs::read_to_string(repo.join(REGISTRY)).unwrap();
    let mut fake = Fake::new(&repo);
    publish_in(&packed, &repo, &mut fake).unwrap();

    let registry = fs::read_to_string(repo.join(REGISTRY)).unwrap();
    let table: toml::Table = registry.parse().unwrap();
    let entry = table["plugins"]["hello"].as_table().unwrap();
    assert_eq!(entry.len(), 1, "{entry:?}");
    assert_eq!(entry["tier"].as_str(), Some("community"));
    // The other entries are as they were.
    let before: toml::Table = registry_before.parse().unwrap();
    let mut without = table["plugins"].as_table().unwrap().clone();
    without.remove("hello");
    assert_eq!(&toml::Value::Table(without), &before["plugins"]);

    let owners = fs::read_to_string(repo.join(CODEOWNERS)).unwrap();
    let lines: Vec<&str> = owners.lines().collect();
    let at = lines
        .iter()
        .position(|l| *l == "/plugins/hello/ @someone")
        .unwrap();
    // After a /plugins/ line, if CODEOWNERS has one: the last matching
    // line wins. (The repo's own CODEOWNERS no longer owns plugins/.)
    if let Some(all) = lines.iter().position(|l| l.starts_with("/plugins/ ")) {
        assert!(at > all, "{owners}");
    }

    // Staged with the plugin's files, in the same commit.
    let calls = fake.lines();
    let add = calls
        .iter()
        .position(|l| l == "git add -- plugins/registry.toml .github/CODEOWNERS")
        .unwrap();
    let login = calls
        .iter()
        .position(|l| l == "gh api user --jq .login")
        .unwrap();
    let commit = calls
        .iter()
        .position(|l| l.starts_with("git commit"))
        .unwrap();
    assert!(login < add && add < commit, "{calls:?}");

    // A republish finds both and adds nothing, and asks for no login.
    let mut again = Fake::new(&repo);
    publish_in(&packed, &repo, &mut again).unwrap();
    assert_eq!(fs::read_to_string(repo.join(REGISTRY)).unwrap(), registry);
    assert_eq!(fs::read_to_string(repo.join(CODEOWNERS)).unwrap(), owners);
    let calls = again.lines();
    assert!(
        !calls.iter().any(|l| l.starts_with("gh api user")),
        "{calls:?}"
    );
    assert!(
        !calls.iter().any(|l| l.starts_with("git add -- ")),
        "{calls:?}"
    );
}

#[test]
fn an_entry_goes_in_name_order_and_a_second_owner_after_the_first() {
    let registry =
        "# head\n\n[plugins.alpha]\ntier = \"official\"\n\n[plugins.zed]\ntier = \"community\"\n";
    let added = with_entry(registry, "mid");
    assert_eq!(
        added,
        "# head\n\n[plugins.alpha]\ntier = \"official\"\n\n[plugins.mid]\ntier = \"community\"\n\n\
         [plugins.zed]\ntier = \"community\"\n"
    );
    assert!(with_entry(registry, "zz").ends_with("[plugins.zz]\ntier = \"community\"\n"));
    let owners = "/plugins/ @hkfe\n# /plugins/<name>/ @<author>\n\n/x @hkfe\n";
    let one = with_owner(owners, "/plugins/a/ @me");
    let two = with_owner(&one, "/plugins/b/ @you");
    assert_eq!(
        two,
        "/plugins/ @hkfe\n# /plugins/<name>/ @<author>\n/plugins/a/ @me\n/plugins/b/ @you\n\n/x @hkfe\n"
    );
}

#[test]
fn a_login_gh_does_not_give_stops_before_the_commit() {
    let temp = tempfile::tempdir().unwrap();
    let packed = pack_dir(&plugin(&temp.path().join("work"), "hello", "\n")).unwrap();
    let repo = checkout_with_registry(temp.path());
    let mut fake = Fake::new(&repo);
    fake.login = "\n";
    let error = publish_in(&packed, &repo, &mut fake).unwrap_err();
    assert!(error.contains("not a GitHub login"), "{error}");
    assert!(error.contains("git reset --hard"), "{error}");
    assert!(!fake.lines().iter().any(|l| l.starts_with("git commit")));
}
