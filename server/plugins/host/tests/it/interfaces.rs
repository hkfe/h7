#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Named interfaces (plugin API v3 13.2): `[provides]` and `[uses]`, what
//! `plugin check` asks of a provider, and the listing the catalog gets.

use std::path::{Path, PathBuf};

use h7_plugins_host::listing::listing;
use h7_plugins_host::manifest::{Manifest, check_dir, parse, to_json};

fn manifest(rest: &str) -> Result<Manifest, String> {
    let toml =
        format!("schema = 4\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"d\"\n{rest}");
    parse(&toml, "plugin.toml").map_err(|problems| {
        (problems.iter())
            .map(|p| p.message.clone())
            .collect::<Vec<_>>()
            .join("\n")
    })
}

#[test]
fn provides_and_uses_read_a_version_and_a_range() {
    let m = manifest("[provides]\npicker = \"1.0\"\n[uses]\npicker = \"^1.0\"\n").unwrap();
    assert_eq!(m.provides["picker"], semver::Version::new(1, 0, 0));
    assert!(m.uses["picker"].matches(&semver::Version::new(1, 0, 0)));
    let json = to_json(&m);
    assert_eq!(json["provides"]["picker"], "1.0");
    assert_eq!(json["uses"]["picker"], "^1.0");
    // The catalog hears what it provides.
    assert_eq!(listing(&m).provides, ["picker"]);
    // None declared: no keys in the JSON.
    let m = manifest("").unwrap();
    assert!(to_json(&m).get("provides").is_none());
}

#[test]
fn an_unknown_interface_a_bad_version_or_an_old_schema_is_refused() {
    let err = manifest("[provides]\npickr = \"1.0\"\n").unwrap_err();
    assert!(err.contains("did you mean picker"), "{err}");
    let err = manifest("[uses]\nstatus = \"^1\"\n").unwrap_err();
    assert!(err.contains("not an interface H7 defines"), "{err}");
    let err = manifest("[provides]\npicker = \"2.0\"\n").unwrap_err();
    assert!(err.contains("H7 defines picker 1.0"), "{err}");
    let err = manifest("[provides]\npicker = \"one\"\n").unwrap_err();
    assert!(err.contains("a version such as"), "{err}");
    let err = manifest("[provides]\npicker = 1\n").unwrap_err();
    assert!(err.contains("a version such as"), "{err}");
    let err = manifest("[uses]\npicker = \"^2\"\n").unwrap_err();
    assert!(err.contains("no version of picker"), "{err}");
    // Plugin API 2 has no named interfaces.
    let toml = "schema = 3\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"d\"\n\
                [provides]\npicker = \"1.0\"\n";
    let err = parse(toml, "plugin.toml").unwrap_err();
    assert!(
        err.iter().any(|p| p.message.contains("plugin API 3")),
        "{err:?}"
    );
}

/// A schema-4 plugin folder with `extra` in its manifest and `code` as
/// its `src/init.luau`.
fn plugin(root: &Path, extra: &str, code: &str) -> PathBuf {
    let dir = root.join("demo");
    for sub in ["src", "tests", "assets"] {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
    }
    let manifest =
        format!("schema = 4\nname = \"demo\"\nversion = \"0.1.0\"\ndescription = \"d\"\n{extra}");
    std::fs::write(dir.join("plugin.toml"), manifest).unwrap();
    std::fs::write(dir.join("README.md"), "# demo\n").unwrap();
    std::fs::write(dir.join("CHANGELOG.md"), "## 0.1.0\n").unwrap();
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    std::fs::write(dir.join("tests").join("a.spec.luau"), "--!strict\n").unwrap();
    dir
}

/// The `[provides]` problems `plugin check` finds.
fn provides_problems(code: &str) -> Vec<String> {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), "[provides]\npicker = \"1.0\"\n", code);
    (check_dir(&dir).into_iter())
        .filter(|p| p.key.first().map(String::as_str) == Some("provides"))
        .map(|p| p.message)
        .collect()
}

#[test]
fn a_picker_provider_without_a_picker_mount_fails_check() {
    let found = provides_problems("--!strict\n");
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("UI:Mount"), "{found:?}");
    let other = "--!strict\nlocal UI = h7:GetService(\"UI\")\n\
                 UI:Mount({ Id = \"list\", Slot = \"panel\", Render = function() end })\n";
    assert_eq!(provides_problems(other).len(), 1);
    let mounted = "--!strict\nlocal UI = h7:GetService(\"UI\")\n\
                   UI:Mount({ Id = \"picker\", Slot = \"panel\", Render = function() end })\n";
    assert_eq!(provides_problems(mounted), Vec::<String>::new());
}
