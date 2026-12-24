#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::cell::RefCell;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use h7_manifest::Level;

use super::check::{self, Toolbox};
use super::new::{self, Features};

/// One run of a fake tool: its name, arguments and working folder.
#[derive(Debug, Clone)]
struct Ran {
    tool: String,
    args: Vec<String>,
    cwd: PathBuf,
}

/// Tools that are all installed (unless `missing` names them), pass
/// unless `fails` gives their output, and record each run. `strict`: a
/// missing tool is an error, as once the check installs its tools.
#[derive(Default)]
struct Fake {
    missing: Vec<&'static str>,
    strict: bool,
    fails: Vec<(&'static str, String)>,
    ran: RefCell<Vec<Ran>>,
}

impl Toolbox for Fake {
    fn find(&self, tool: &str) -> Option<PathBuf> {
        (!self.missing.contains(&tool)).then(|| PathBuf::from(format!("/fake/{tool}")))
    }

    fn run(&self, program: &Path, args: &[OsString], cwd: &Path) -> io::Result<(bool, String)> {
        let tool = program.file_name().unwrap().to_string_lossy().into_owned();
        self.ran.borrow_mut().push(Ran {
            tool: tool.clone(),
            args: args
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect(),
            cwd: cwd.to_path_buf(),
        });
        match self.fails.iter().find(|(t, _)| *t == tool) {
            Some((_, output)) => Ok((false, output.clone())),
            None => Ok((true, String::new())),
        }
    }

    fn missing_is_error(&self) -> bool {
        self.strict
    }
}

/// A home with H7's type bundles and tool configs.
fn home(root: &Path) -> PathBuf {
    let home = root.join("home");
    for file in ["types/h7.d.luau", "types/h7-test.d.luau"] {
        fs::create_dir_all(home.join(file).parent().unwrap()).unwrap();
        fs::write(home.join(file), "").unwrap();
    }
    fs::create_dir_all(home.join("tools")).unwrap();
    for file in ["stylua.toml", "selene.toml", "selene-tests.toml"] {
        fs::write(home.join("tools").join(file), "").unwrap();
    }
    home
}

fn all_features() -> Vec<Features> {
    let mut out = Vec::new();
    // No tools: H7 does not serve the Tools service in this version.
    for bits in 0..4u8 {
        out.push(Features {
            ui: bits & 1 != 0,
            tools: false,
            storage: bits & 2 != 0,
        });
    }
    out
}

#[test]
fn a_new_plugin_passes_the_check_with_every_feature_set() {
    for features in all_features() {
        let root = tempfile::tempdir().unwrap();
        let home = home(root.path());
        let dir = new::create("my-plugin", root.path(), features, &home).unwrap();
        assert_eq!(dir, root.path().join("my-plugin"));
        let fake = Fake::default();
        let checked = check::check(&dir, &home, &fake, false);
        let shown: Vec<String> = checked.problems.iter().map(|p| p.to_string()).collect();
        assert!(shown.is_empty(), "{features:?}: {shown:#?}");
        let tools: Vec<String> = fake.ran.borrow().iter().map(|r| r.tool.clone()).collect();
        // Types and lint once for src/ and once for tests/.
        assert_eq!(
            tools,
            ["luau-lsp", "luau-lsp", "stylua", "selene", "selene"],
            "{features:?}"
        );
    }
}

#[test]
fn the_tools_get_h7s_bundles_configs_and_the_plugins_files() {
    let root = tempfile::tempdir().unwrap();
    let home = home(root.path());
    let dir = new::create("demo", root.path(), Features::default(), &home).unwrap();
    let own = home.join("types").join("plugins").join("demo");
    fs::create_dir_all(&own).unwrap();
    fs::write(own.join("settings.d.luau"), "").unwrap();
    let fake = Fake::default();
    check::check(&dir, &home, &fake, false);
    let ran = fake.ran.borrow();
    let src = |name: &str| dir.join("src").join(name).to_string_lossy().into_owned();
    let spec = dir
        .join("tests")
        .join("demo.spec.luau")
        .to_string_lossy()
        .into_owned();
    let types = home.join("types");
    let def = |name: &str, path: &Path| format!("--definitions=@{name}={}", path.display());

    assert_eq!(
        ran[0].args,
        [
            "analyze".into(),
            "--platform=standard".into(),
            format!("--settings={}", types.join("luau-lsp.json").display()),
            def("h7", &types.join("h7.d.luau")),
            def("h7_plugin0", &own.join("settings.d.luau")),
            src("greet.luau"),
            src("init.luau"),
        ]
    );
    assert_eq!(ran[1].args[3], def("h7", &types.join("h7-test.d.luau")));
    // Requires are relative to the file, as H7 loads them.
    assert_eq!(
        fs::read_to_string(types.join("luau-lsp.json")).unwrap(),
        check::LSP_SETTINGS
    );
    let settings: serde_json::Value = serde_json::from_str(check::LSP_SETTINGS).unwrap();
    assert_eq!(
        settings["luau-lsp.require.useOriginalRequireByStringSemantics"],
        true
    );
    assert_eq!(ran[1].args.last().unwrap(), &spec);

    let tools = home.join("tools");
    assert_eq!(
        ran[2].args,
        [
            "--check".into(),
            "--config-path".into(),
            tools.join("stylua.toml").to_string_lossy().into_owned(),
            src("greet.luau"),
            src("init.luau"),
            spec.clone(),
        ]
    );
    // selene runs from <home>/tools, where H7's h7.yml is.
    assert_eq!(ran[3].cwd, tools);
    assert_eq!(
        ran[3].args[..2],
        [
            "--config".to_string(),
            tools.join("selene.toml").to_string_lossy().into_owned()
        ]
    );
    assert_eq!(
        ran[4].args[1],
        tools
            .join("selene-tests.toml")
            .to_string_lossy()
            .into_owned()
    );
    assert_eq!(ran[4].args.last().unwrap(), &spec);
}

#[test]
fn a_failing_tool_is_an_error_per_line_with_short_paths() {
    let root = tempfile::tempdir().unwrap();
    let home = home(root.path());
    let dir = new::create("demo", root.path(), Features::default(), &home).unwrap();
    let init = dir.join("src").join("init.luau");
    let output = format!(
        "[INFO] Loading definitions file: @h7\n{}(3,7): TypeError: Unknown global 'nope'\n\n",
        init.display()
    );
    let fake = Fake {
        fails: vec![("luau-lsp", output), ("selene", String::new())],
        ..Fake::default()
    };
    let checked = check::check(&dir, &home, &fake, false);
    assert!(checked.failed());
    let shown: Vec<String> = checked.problems.iter().map(|p| p.to_string()).collect();
    let src_dir = format!("src{}", std::path::MAIN_SEPARATOR);
    assert!(
        shown.contains(&format!(
            "error h7/types: {src_dir}init.luau(3,7): TypeError: Unknown global 'nope'"
        )),
        "{shown:#?}"
    );
    assert!(
        shown.contains(&"error h7/lint: selene failed and said nothing".to_string()),
        "{shown:#?}"
    );
    // luau-lsp's log line is left out.
    assert!(!shown.iter().any(|l| l.contains("[INFO]")), "{shown:#?}");
}

#[test]
fn a_tool_not_installed_is_skipped_with_a_warning() {
    let root = tempfile::tempdir().unwrap();
    let home = home(root.path());
    let dir = new::create("demo", root.path(), Features::default(), &home).unwrap();
    let fake = Fake {
        missing: vec!["stylua", "selene"],
        ..Fake::default()
    };
    let checked = check::check(&dir, &home, &fake, false);
    assert!(!checked.failed());
    let codes: Vec<(&str, Level)> = checked
        .problems
        .iter()
        .map(|p| (p.code.as_str(), p.level))
        .collect();
    assert_eq!(codes, [("h7/style", Level::Warn), ("h7/lint", Level::Warn)]);
    assert!(
        checked.problems[0]
            .message
            .contains("stylua is not installed")
    );
    // Types still ran, for src/ and tests/.
    assert_eq!(fake.ran.borrow().len(), 2);
}

#[test]
fn a_home_without_types_gets_the_binarys_bundles() {
    // A fresh machine or registry CI: no server ever started in the home.
    // On 0.5.0 it got the v1 definitions and no test bundle, so the types
    // stage failed on every schema-3 plugin.
    for strict in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let home = home(root.path());
        let dir = new::create("demo", root.path(), Features::default(), &home).unwrap();
        fs::remove_dir_all(home.join("types")).unwrap();
        let fake = Fake {
            strict,
            ..Fake::default()
        };
        let checked = check::check(&dir, &home, &fake, false);
        let types = home.join("types");
        let main = types.join("h7.d.luau");
        let test = types.join("h7-test.d.luau");
        assert_eq!(fs::read_to_string(&main).unwrap(), h7_api::TYPES);
        assert_eq!(fs::read_to_string(&test).unwrap(), h7_api::TEST_TYPES);
        // Types ran for src/ and for tests/, each with its bundle.
        let ran = fake.ran.borrow();
        let lsp: Vec<&Ran> = ran.iter().filter(|r| r.tool == "luau-lsp").collect();
        assert_eq!(lsp.len(), 2);
        assert_eq!(
            lsp[0].args[3],
            format!("--definitions=@h7={}", main.display())
        );
        assert_eq!(
            lsp[1].args[3],
            format!("--definitions=@h7={}", test.display())
        );
        assert!(checked.problems.is_empty(), "{:#?}", checked.problems);
    }
}

#[test]
fn a_home_missing_the_test_bundle_gets_both_and_keeps_none_stale() {
    // A 0.4 home: the v1 definitions and no test bundle. Both are
    // replaced by the binary's.
    let root = tempfile::tempdir().unwrap();
    let home = home(root.path());
    let dir = new::create("demo", root.path(), Features::default(), &home).unwrap();
    let types = home.join("types");
    fs::write(types.join("h7.d.luau"), h7_lua::TYPES).unwrap();
    fs::remove_file(types.join("h7-test.d.luau")).unwrap();
    let checked = check::check(&dir, &home, &Fake::default(), false);
    assert!(checked.problems.is_empty(), "{:#?}", checked.problems);
    assert_eq!(
        fs::read_to_string(types.join("h7.d.luau")).unwrap(),
        h7_api::TYPES
    );
    assert_eq!(
        fs::read_to_string(types.join("h7-test.d.luau")).unwrap(),
        h7_api::TEST_TYPES
    );
}

#[test]
fn a_new_plugin_with_the_longest_name_fits_stylua_columns() {
    // StyLua's limit is 120 columns, a tab counting 4; a longer line
    // fails h7/style.
    let name = format!("a{}c", "-b".repeat(19));
    assert!(h7_manifest::valid_name(&name) && name.len() == 40);
    let root = tempfile::tempdir().unwrap();
    let home = home(root.path());
    let all = Features {
        ui: true,
        tools: true,
        storage: true,
    };
    let dir = new::create(&name, root.path(), all, &home).unwrap();
    for file in ["src/init.luau", "src/greet.luau"]
        .map(String::from)
        .into_iter()
        .chain([format!("tests/{name}.spec.luau")])
    {
        let text = fs::read_to_string(dir.join(&file)).unwrap();
        for line in text.lines().filter(|l| !l.trim_start().starts_with("--")) {
            let width = line.replace('\t', "    ").chars().count();
            assert!(width <= 120, "{file}: {width} columns: {line}");
        }
    }
}

#[test]
fn the_check_runs_exactly_the_check_tools() {
    // M2.4's toolchain must install every tool the check runs, luau-lsp
    // included.
    let root = tempfile::tempdir().unwrap();
    let home = home(root.path());
    let dir = new::create("demo", root.path(), Features::default(), &home).unwrap();
    let fake = Fake::default();
    check::check(&dir, &home, &fake, false);
    let mut ran: Vec<String> = fake.ran.borrow().iter().map(|r| r.tool.clone()).collect();
    ran.sort();
    ran.dedup();
    let mut want = check::CHECK_TOOLS.to_vec();
    want.sort();
    assert_eq!(ran, want);
}

#[test]
fn a_missing_tool_or_config_fails_once_the_tools_are_installed_by_the_check() {
    for tool in check::CHECK_TOOLS {
        let root = tempfile::tempdir().unwrap();
        let home = home(root.path());
        let dir = new::create("demo", root.path(), Features::default(), &home).unwrap();
        let fake = Fake {
            missing: vec![tool],
            strict: true,
            ..Fake::default()
        };
        let checked = check::check(&dir, &home, &fake, true);
        assert!(checked.failed(), "{tool}");
        let errors: Vec<String> = (checked.problems.iter())
            .filter(|p| p.level == Level::Error)
            .map(|p| p.to_string())
            .collect();
        // Said once, with `--fix` too.
        assert_eq!(errors.len(), 1, "{tool}: {errors:#?}");
        assert!(
            errors[0].contains(&format!("{tool} is not installed")),
            "{errors:#?}"
        );
    }
    let root = tempfile::tempdir().unwrap();
    let home = home(root.path());
    let dir = new::create("demo", root.path(), Features::default(), &home).unwrap();
    fs::remove_file(home.join("tools").join("selene.toml")).unwrap();
    let fake = Fake {
        strict: true,
        ..Fake::default()
    };
    let checked = check::check(&dir, &home, &fake, false);
    assert!(checked.failed());
}

#[test]
fn fix_formats_before_the_check() {
    let root = tempfile::tempdir().unwrap();
    let home = home(root.path());
    let dir = new::create("demo", root.path(), Features::default(), &home).unwrap();
    let fake = Fake::default();
    check::check(&dir, &home, &fake, true);
    let ran = fake.ran.borrow();
    assert_eq!(ran[0].tool, "stylua");
    assert_eq!(ran[0].args[0], "--config-path");
    assert!(
        ran.iter()
            .skip(1)
            .any(|r| r.args.first().is_some_and(|a| a == "--check"))
    );
}

#[test]
fn fix_leaves_linked_src_and_tests_folders_alone() {
    let root = tempfile::tempdir().unwrap();
    let home = home(root.path());
    let dir = new::create("demo", root.path(), Features::default(), &home).unwrap();
    let outside = root.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("init.luau"), "").unwrap();
    fs::write(outside.join("demo.spec.luau"), "").unwrap();
    for folder in ["src", "tests"] {
        fs::remove_dir_all(dir.join(folder)).unwrap();
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&outside, dir.join(folder)).is_ok();
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_dir(&outside, dir.join(folder)).is_ok();
        if !made {
            // Windows without the right to make links.
            return;
        }
    }
    let fake = Fake::default();
    let checked = check::check(&dir, &home, &fake, true);
    let ran = fake.ran.borrow();
    let given: Vec<&String> = ran.iter().flat_map(|r| &r.args).collect();
    assert!(
        !given
            .iter()
            .any(|a| a.contains(".luau") && !a.contains("--definitions")),
        "{given:#?}"
    );
    let shown: Vec<String> = checked.problems.iter().map(|p| p.to_string()).collect();
    assert!(
        shown.iter().any(|m| m.contains("src is a link")),
        "{shown:#?}"
    );
}

#[test]
fn a_schema_2_plugin_gets_no_luau_tools() {
    let root = tempfile::tempdir().unwrap();
    let home = home(root.path());
    let dir = root.path().join("old");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("plugin.toml"),
        "schema = 2\nname = \"old\"\nversion = \"0.1.0\"\ndescription = \"d\"\n[h7]\napi = \"^1\"\n",
    )
    .unwrap();
    fs::write(dir.join("init.luau"), "").unwrap();
    let fake = Fake::default();
    let checked = check::check(&dir, &home, &fake, true);
    assert!(checked.problems.is_empty());
    assert!(fake.ran.borrow().is_empty());
}

/// `h7 plugin play --record` is not available in 0.5.0, so the scaffold's
/// README must not send authors to it for their screenshot.
#[test]
fn the_scaffold_readme_asks_for_a_screenshot_without_record() {
    let home = Path::new("/h7home");
    for features in all_features() {
        let files = new::files("demo", features, home);
        let (_, readme) = files.iter().find(|(rel, _)| rel == "README.md").unwrap();
        let readme = String::from_utf8_lossy(readme);
        assert!(!readme.contains("--record"), "{readme}");
        if features.ui {
            assert!(readme.contains("taken by hand"), "{readme}");
        }
    }
}

#[test]
fn new_refuses_bad_names_and_full_folders() {
    let root = tempfile::tempdir().unwrap();
    let home = home(root.path());
    for name in ["Bad", "1x", "plugins", "con", "a b", ""] {
        let e = new::create(name, root.path(), Features::default(), &home).unwrap_err();
        assert!(e.contains("is not a plugin name"), "{name}: {e}");
    }
    fs::create_dir_all(root.path().join("full")).unwrap();
    fs::write(root.path().join("full").join("x"), "").unwrap();
    let e = new::create("full", root.path(), Features::default(), &home).unwrap_err();
    assert!(e.contains("is not empty"), "{e}");
    assert_eq!(fs::read_dir(root.path().join("full")).unwrap().count(), 1);
    // An empty folder is fine.
    fs::create_dir_all(root.path().join("empty")).unwrap();
    new::create("empty", root.path(), Features::default(), &home).unwrap();
}

#[test]
fn with_takes_ui_tools_and_storage() {
    assert_eq!(
        Features::parse("storage, ui,ui").unwrap(),
        Features {
            ui: true,
            tools: false,
            storage: true
        }
    );
    assert!(Features::parse("ui,net").unwrap_err().contains("\"net\""));
    // H7 does not serve the Tools service in this version: a plugin made
    // with a tool would fail the check, so the scaffold refuses it.
    let e = Features::parse("ui,tools").unwrap_err();
    assert!(e.contains("not available in this version of H7"), "{e}");
}

#[test]
fn the_editor_settings_point_luau_lsp_at_the_homes_types() {
    let home = Path::new("/h7home");
    let files = new::files("demo", Features::default(), home);
    let (_, settings) = files
        .iter()
        .find(|(rel, _)| rel == ".vscode/settings.json")
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(settings).unwrap();
    let defs: Vec<&str> = json["luau-lsp.types.definitionFiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(
        defs,
        [home.join("types").join("h7-test.d.luau").to_string_lossy()]
    );
    assert_eq!(json["luau-lsp.require.mode"], "relativeToFile");
    // As `h7 plugin check` runs it: requires relative to the file, init
    // files included.
    assert_eq!(
        json["luau-lsp.require.useOriginalRequireByStringSemantics"],
        true
    );
    let (_, luaurc) = files.iter().find(|(rel, _)| rel == ".luaurc").unwrap();
    let luaurc: serde_json::Value = serde_json::from_slice(luaurc).unwrap();
    assert_eq!(luaurc["languageMode"], "strict");
}

#[test]
fn fix_with_stylua_missing_warns_once() {
    let root = tempfile::tempdir().unwrap();
    let home = home(root.path());
    let dir = new::create("demo", root.path(), Features::default(), &home).unwrap();
    let fake = Fake {
        missing: vec!["stylua"],
        ..Fake::default()
    };
    let checked = check::check(&dir, &home, &fake, true);
    let style: Vec<String> = (checked.problems.iter())
        .filter(|p| p.code.as_str() == "h7/style")
        .map(|p| p.to_string())
        .collect();
    assert_eq!(style.len(), 1, "{style:#?}");

    // The same for a missing stylua.toml.
    fs::remove_file(home.join("tools").join("stylua.toml")).unwrap();
    let checked = check::check(&dir, &home, &Fake::default(), true);
    let style = (checked.problems.iter())
        .filter(|p| p.code.as_str() == "h7/style")
        .count();
    assert_eq!(style, 1);
}

#[test]
fn a_plugins_tool_configs_must_match_h7s() {
    let root = tempfile::tempdir().unwrap();
    let home = home(root.path());
    fs::write(
        home.join("tools").join("stylua.toml"),
        "indent_type = \"Tabs\"\n",
    )
    .unwrap();
    let dir = new::create("cfg", root.path(), Features::default(), &home).unwrap();
    let layout = |dir: &Path| -> Vec<String> {
        (check::check(dir, &home, &Fake::default(), false).problems)
            .iter()
            .filter(|p| p.code.as_str() == "h7/layout")
            .map(|p| p.message.clone())
            .collect()
    };
    // The same bytes, or with CRLF line endings, match.
    fs::write(dir.join(".stylua.toml"), "indent_type = \"Tabs\"\r\n").unwrap();
    fs::write(dir.join("selene.toml"), "").unwrap();
    assert!(layout(&dir).is_empty(), "{:?}", layout(&dir));
    fs::write(dir.join(".stylua.toml"), "indent_type = \"Spaces\"\n").unwrap();
    fs::write(dir.join("selene.toml"), "std = \"roblox\"\n").unwrap();
    let got = layout(&dir);
    assert_eq!(got.len(), 2, "{got:?}");
    assert!(got[0].starts_with(".stylua.toml differs"), "{got:?}");
    assert!(got[1].starts_with("selene.toml differs"), "{got:?}");
    // Without H7's copy there is nothing to compare with.
    fs::remove_file(home.join("tools").join("selene.toml")).unwrap();
    assert_eq!(layout(&dir).len(), 1);
}

#[test]
fn plugin_tools_installs_exactly_the_tools_the_check_runs() {
    // On 0.5.0 `plugin tools` required luau-analyze, which the check never
    // runs, and let luau-lsp, which runs its types, fail with exit 0.
    assert_eq!(check::CHECK_TOOLS, crate::toolchain::CHECK_TOOLS);
}

#[test]
fn only_the_pinned_build_of_a_tool_is_run() {
    // A folder of another version (a newer pin left behind, or one made by
    // hand), and one of the pinned version without its install's hash, are
    // never run: on 0.5.0 the newest `<tool>-<version>-*` folder was.
    let root = tempfile::tempdir().unwrap();
    let tools = root.path().join("tools");
    let exe = format!("stylua{}", std::env::consts::EXE_SUFFIX);
    let pinned = &crate::toolchain::pinned().tools["stylua"].version;
    for folder in [
        "stylua-9.9.9-other-aa".to_string(),
        format!("stylua-{pinned}-{}-bb", crate::toolchain::platform()),
    ] {
        fs::create_dir_all(tools.join(&folder)).unwrap();
        fs::write(tools.join(&folder).join(&exe), "fake stylua").unwrap();
    }
    let installed = check::Installed {
        home: root.path().to_path_buf(),
    };
    assert_eq!(installed.find("stylua"), None);
}

/// A toolbox whose StyLua reads stdin: it records each input and its
/// arguments, and prints `formatted`.
#[derive(Default)]
struct Piped {
    fake: Fake,
    formatted: Vec<u8>,
    inputs: RefCell<Vec<(Vec<String>, Vec<u8>)>>,
}

impl Toolbox for Piped {
    fn find(&self, tool: &str) -> Option<PathBuf> {
        self.fake.find(tool)
    }

    fn run(&self, program: &Path, args: &[OsString], cwd: &Path) -> io::Result<(bool, String)> {
        self.fake.run(program, args, cwd)
    }

    fn missing_is_error(&self) -> bool {
        false
    }

    fn run_input(
        &self,
        _program: &Path,
        args: &[OsString],
        _cwd: &Path,
        input: &[u8],
    ) -> io::Result<(bool, Vec<u8>, String)> {
        let args = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        self.inputs.borrow_mut().push((args, input.to_vec()));
        Ok((true, self.formatted.clone(), String::new()))
    }
}

#[test]
fn a_file_with_crlf_line_endings_goes_to_stylua_with_lf_ones() {
    // Git for Windows checks a plugin's own repo out with CRLF: StyLua's
    // `line_endings = "Unix"` failed every line of every file.
    let root = tempfile::tempdir().unwrap();
    let home = home(root.path());
    let dir = new::create("demo", root.path(), Features::default(), &home).unwrap();
    let greet = dir.join("src").join("greet.luau");
    let lf = fs::read(&greet).unwrap();
    let crlf = String::from_utf8(lf.clone()).unwrap().replace('\n', "\r\n");
    fs::write(&greet, &crlf).unwrap();
    let piped = Piped::default();
    let checked = check::check(&dir, &home, &piped, false);
    assert!(!checked.failed(), "{:?}", checked.problems);
    let inputs = piped.inputs.borrow();
    assert_eq!(inputs.len(), 1);
    let (args, input) = &inputs[0];
    assert_eq!(input, &lf);
    let path = greet.to_string_lossy().into_owned();
    assert_eq!(args[0], "--check");
    assert_eq!(
        args[args.len() - 3..],
        ["--stdin-filepath".to_string(), path.clone(), "-".into()]
    );
    // The other files are checked as files, as before.
    let ran = piped.fake.ran.borrow();
    let stylua = ran.iter().find(|r| r.tool == "stylua").unwrap();
    assert!(!stylua.args.contains(&path), "{:?}", stylua.args);
    assert!(stylua.args.iter().any(|a| a.ends_with("init.luau")));
}

#[test]
fn fix_keeps_a_crlf_file_crlf() {
    let root = tempfile::tempdir().unwrap();
    let home = home(root.path());
    let dir = new::create("demo", root.path(), Features::default(), &home).unwrap();
    let greet = dir.join("src").join("greet.luau");
    fs::write(&greet, "local  x=1\r\nreturn x\r\n").unwrap();
    let piped = Piped {
        formatted: b"local x = 1\nreturn x\n".to_vec(),
        ..Piped::default()
    };
    check::check(&dir, &home, &piped, true);
    assert_eq!(
        fs::read_to_string(&greet).unwrap(),
        "local x = 1\r\nreturn x\r\n"
    );
    let inputs = piped.inputs.borrow();
    assert_eq!(inputs[0].1, b"local  x=1\nreturn x\n");
    assert_ne!(inputs[0].0[0], "--check");
}

#[test]
fn the_check_writes_the_plugins_types_with_its_dependencies_exports() {
    // The types stage loads `<home>/types/plugins/<name>/`, which nothing
    // wrote on 0.5.0: a plugin using `Exports_<dep>` could not pass.
    let root = tempfile::tempdir().unwrap();
    let home = home(root.path());
    let lib = new::create("lib", root.path(), Features::default(), &home).unwrap();
    let manifest = fs::read_to_string(lib.join("plugin.toml")).unwrap();
    fs::write(
        lib.join("plugin.toml"),
        format!("{manifest}\n[exports]\nversion = \"0.1.0\"\n"),
    )
    .unwrap();
    fs::write(
        lib.join("src").join("exports.luau"),
        "--!strict\nexport type Exports = { Count: number }\n",
    )
    .unwrap();
    let dir = new::create("demo", root.path(), Features::default(), &home).unwrap();
    let manifest = fs::read_to_string(dir.join("plugin.toml")).unwrap();
    fs::write(
        dir.join("plugin.toml"),
        format!("{manifest}\n[dependencies]\nlib = \"^0.1\"\n"),
    )
    .unwrap();
    let fake = Fake::default();
    let checked = check::check(&dir, &home, &fake, false);
    let own = home.join("types").join("plugins").join("demo");
    let deps = fs::read_to_string(own.join("deps.d.luau")).unwrap();
    assert!(deps.contains("Exports_lib"), "{deps}");
    assert!(own.join("settings.d.luau").is_file());
    let ran = fake.ran.borrow();
    let defs: Vec<&String> = (ran[0].args.iter())
        .filter(|a| a.starts_with("--definitions=@h7_plugin"))
        .collect();
    assert_eq!(defs.len(), 2, "{:?}", ran[0].args);
    assert!(
        !(checked.problems.iter()).any(|p| p.code.as_str() == "h7/exports_types"),
        "{:?}",
        checked.problems
    );

    // A dependency that is nowhere is a warning, and no Exports_ type.
    fs::remove_dir_all(&lib).unwrap();
    let checked = check::check(&dir, &home, &Fake::default(), false);
    let warned: Vec<String> = (checked.problems.iter())
        .filter(|p| p.code.as_str() == "h7/exports_types")
        .map(|p| p.to_string())
        .collect();
    assert_eq!(warned.len(), 1, "{:?}", checked.problems);
    assert!(warned[0].contains("lib is not installed"), "{warned:?}");
    assert!(!own.join("deps.d.luau").exists());
}

/// `h7 plugin check` installs the tools it needs on first use (spec 13.3):
/// each at most once per check, however many stages and folders need it.
/// One it cannot install fails every stage that needs it, with why and
/// how to install it by hand.
#[test]
fn the_check_installs_each_missing_tool_once_and_a_failed_install_is_an_error() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let root = tempfile::tempdir().unwrap();
    let home = home(root.path());
    let a = new::create("a", root.path(), Features::default(), &home).unwrap();
    let b = new::create("b", root.path(), Features::default(), &home).unwrap();
    let tries = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&tries);
    let install: check::Install = Box::new(move |_, tool| {
        counted.fetch_add(1, Ordering::SeqCst);
        Err(format!("cannot download {tool}: offline"))
    });
    let fetching = check::Fetching::with(&home, install, true);
    for dir in [&a, &b] {
        let checked = check::check(dir, &home, &fetching, false);
        assert!(checked.failed());
        let errors: Vec<String> = (checked.problems.iter())
            .filter(|p| p.level == Level::Error)
            .map(|p| p.to_string())
            .collect();
        assert_eq!(errors.len(), 3, "{errors:#?}");
        for (code, tool) in [
            ("types", "luau-lsp"),
            ("style", "stylua"),
            ("lint", "selene"),
        ] {
            let line = (errors.iter())
                .find(|e| e.contains(&format!("h7/{code}")))
                .unwrap_or_else(|| panic!("no h7/{code} in {errors:#?}"));
            assert!(
                line.contains(&format!(
                    "{tool} could not be installed into {} (cannot download {tool}: offline); \
                     run `h7 plugin tools` to try again",
                    home.join("tools").display()
                )),
                "{line}"
            );
        }
    }
    // luau-lsp, stylua and selene, once each for both folders.
    assert_eq!(tries.load(Ordering::SeqCst), 3);
}

#[test]
fn an_installed_tool_is_found_without_installing_it_again() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let root = tempfile::tempdir().unwrap();
    let tries = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&tries);
    let install: check::Install = Box::new(move |home, tool| {
        counted.fetch_add(1, Ordering::SeqCst);
        Ok(home.join("tools").join(tool))
    });
    let fetching = check::Fetching::with(root.path(), install, true);
    let want = Some(root.path().join("tools").join("stylua"));
    assert_eq!(fetching.find("stylua"), want);
    assert_eq!(fetching.find("stylua"), want);
    assert_eq!(fetching.why_missing("stylua"), None);
    assert_eq!(tries.load(Ordering::SeqCst), 1);
    assert!(fetching.missing_is_error());
}

/// On a platform with no build of a tool the check runs, nothing would
/// install it: its stage is skipped with a warning.
#[test]
fn a_platform_without_a_build_only_warns() {
    let root = tempfile::tempdir().unwrap();
    let home = home(root.path());
    let dir = new::create("a", root.path(), Features::default(), &home).unwrap();
    let install: check::Install =
        Box::new(|_, tool| Err(format!("{tool} has no build for this platform")));
    let fetching = check::Fetching::with(&home, install, false);
    let checked = check::check(&dir, &home, &fetching, false);
    assert!(!checked.failed(), "{:#?}", checked.problems);
    let warned = (checked.problems.iter())
        .filter(|p| p.level == Level::Warn && p.to_string().contains("could not be installed"))
        .count();
    assert_eq!(warned, 3, "{:#?}", checked.problems);
}
