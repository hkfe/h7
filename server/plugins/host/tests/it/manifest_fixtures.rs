//! The shared cases in `devtools/qa/fixtures/`: every manifest case
//! (`manifest/<case>.toml` or the folder `manifest/<case>/`, with
//! `<case>.expected.json`), and the semver cases the Python installer
//! checks too.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use serde_json::Value as J;

fn repo() -> PathBuf {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    here.ancestors()
        .find(|p| p.join("devtools").join("qa").join("fixtures").is_dir())
        .expect("the repo root, with devtools/qa/fixtures")
        .to_path_buf()
}

fn lookup<'a>(json: &'a J, dotted: &str) -> Option<&'a J> {
    dotted.split('.').try_fold(json, |j, part| j.get(part))
}

#[test]
fn manifest_cases() {
    let dir = repo()
        .join("devtools")
        .join("qa")
        .join("fixtures")
        .join("manifest");
    let mut cases: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.to_string_lossy().ends_with(".expected.json"))
        .collect();
    cases.sort();
    assert!(
        cases.len() >= 20,
        "found only {} cases in {}",
        cases.len(),
        dir.display()
    );
    let mut failures = Vec::new();
    for expected_path in &cases {
        let file = expected_path.file_name().unwrap().to_string_lossy();
        let case = file.trim_end_matches(".expected.json");
        let expected: J =
            serde_json::from_str(&std::fs::read_to_string(expected_path).unwrap()).unwrap();
        let folder = dir.join(case);
        let toml = dir.join(format!("{case}.toml"));
        let result = if folder.is_dir() {
            h7_plugins_host::manifest::parse_dir(&folder)
        } else {
            h7_plugins_host::manifest::parse(
                &std::fs::read_to_string(&toml).unwrap(),
                &toml.to_string_lossy(),
            )
        };
        match (expected["valid"].as_bool().unwrap(), result) {
            (true, Ok(m)) => {
                let json = h7_plugins_host::manifest::to_json(&m);
                for (key, want) in expected["normalized"].as_object().unwrap() {
                    if lookup(&json, key) != Some(want) {
                        failures.push(format!(
                            "{case}: {key} is {:?}, expected {want}",
                            lookup(&json, key)
                        ));
                    }
                }
                let codes: Vec<&str> = m.warnings.iter().map(|p| p.code.as_str()).collect();
                let want: Vec<&str> = expected
                    .get("warnings")
                    .and_then(J::as_array)
                    .map(|w| w.iter().filter_map(J::as_str).collect())
                    .unwrap_or_default();
                if codes != want {
                    failures.push(format!("{case}: warnings {codes:?}, expected {want:?}"));
                }
            }
            (true, Err(problems)) => {
                failures.push(format!("{case}: refused, expected valid: {problems:?}"))
            }
            (false, Ok(_)) => failures.push(format!(
                "{case}: accepted, expected {}",
                expected["problem"]
            )),
            (false, Err(problems)) => {
                let key: Vec<String> = expected["key"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|k| k.as_str().unwrap().to_string())
                    .collect();
                let code = expected["problem"].as_str().unwrap();
                if !problems
                    .iter()
                    .any(|p| p.code.as_str() == code && p.key == key)
                {
                    failures.push(format!(
                        "{case}: no {code} at {key:?}; got {:?}",
                        problems
                            .iter()
                            .map(|p| (p.code.as_str(), &p.key, &p.message))
                            .collect::<Vec<_>>()
                    ));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} failing cases:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn problems_name_their_line_and_column() {
    let text = "schema = 2\nname = \"x\"\nversion = \"0.1.0\"\ndescription = \"d\"\n[h7]\napi = \"^1\"\n[settings.a]\ntype = \"int\"\ndefault = \"no\"\n";
    let problems = h7_plugins_host::manifest::parse(text, "plugin.toml").unwrap_err();
    let p = problems
        .iter()
        .find(|p| p.key == ["settings", "a", "default"])
        .unwrap();
    assert_eq!(p.at, Some(("plugin.toml".to_string(), 9, 1)));
    let broken =
        h7_plugins_host::manifest::parse("name = \"x\"\nversion = \n", "plugin.toml").unwrap_err();
    assert_eq!(broken[0].at.as_ref().map(|a| a.1), Some(2));
}

#[test]
fn semver_cases_match_the_python_installer() {
    let path = repo()
        .join("devtools")
        .join("qa")
        .join("fixtures")
        .join("semver.json");
    let cases: J = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let text = |v: &J| v.as_str().unwrap().to_string();
    for m in cases["matches"].as_array().unwrap() {
        let (req, version, want) = (text(&m[0]), text(&m[1]), m[2].as_bool().unwrap());
        let got = semver::VersionReq::parse(&req)
            .unwrap()
            .matches(&semver::Version::parse(&version).unwrap());
        assert_eq!(got, want, "{req} against {version}");
    }
    for r in cases["invalid_reqs"].as_array().unwrap() {
        assert!(
            semver::VersionReq::parse(&text(r)).is_err(),
            "{r} should not parse"
        );
    }
    for r in cases["valid_reqs"].as_array().unwrap() {
        assert!(
            semver::VersionReq::parse(&text(r)).is_ok(),
            "{r} should parse"
        );
    }
    for v in cases["invalid_versions"].as_array().unwrap() {
        assert!(
            semver::Version::parse(&text(v)).is_err(),
            "{v} should not parse"
        );
    }
    for v in cases["valid_versions"].as_array().unwrap() {
        assert!(semver::Version::parse(&text(v)).is_ok(), "{v} should parse");
    }
    let order: Vec<semver::Version> = cases["order"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| semver::Version::parse(&text(v)).unwrap())
        .collect();
    for pair in order.windows(2) {
        assert!(pair[0] < pair[1], "{} < {}", pair[0], pair[1]);
    }
}

/// Every plugin of the registry that starts on this H7 reads, and so does
/// the folder of each default setting: a default always checks against its
/// own setting. One marked incompatible in plugins/registry.toml is left
/// out: it is built on 0.5's services (`event:Sessions.TurnEnded`).
#[test]
fn every_registry_plugin_reads_and_its_defaults_check() {
    let registry = repo().join("plugins");
    let data: toml::Table =
        toml::from_str(&std::fs::read_to_string(registry.join("registry.toml")).unwrap()).unwrap();
    let incompatible = |name: &str| {
        data["plugins"]
            .get(name)
            .is_some_and(|p| p.get("incompatible").is_some())
    };
    let mut seen = 0;
    for entry in std::fs::read_dir(&registry).unwrap() {
        let path = entry.unwrap().path();
        if incompatible(&path.file_name().unwrap().to_string_lossy()) {
            continue;
        }
        // A v1 plugin has init.luau at its top, a ported one in src/.
        if !path.join("init.luau").is_file() && !path.join("src").join("init.luau").is_file() {
            continue;
        }
        let m = h7_plugins_host::manifest::parse_dir(&path)
            .unwrap_or_else(|p| panic!("{}: {p:?}", path.display()));
        assert_eq!(
            m.name,
            path.file_name().unwrap().to_string_lossy(),
            "{}",
            path.display()
        );
        for s in &m.settings {
            if let Some(d) = &s.default {
                assert!(
                    h7_plugins_host::manifest::validate_value(s, d).is_ok(),
                    "{}: {}",
                    m.name,
                    s.key
                );
            }
        }
        seen += 1;
    }
    assert!(seen >= 10, "only {seen} plugins in {}", registry.display());
}

/// The `--!` header cases devtools/scripts/registry.py and h7-lua check too: a
/// schema-1 folder's `--! run:` line gives exactly those names (less the
/// ones that are not program names, which it warns about).
#[test]
fn header_words_match_the_registry_script() {
    let path = repo()
        .join("devtools")
        .join("qa")
        .join("fixtures")
        .join("header-words.json");
    let cases: J = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    for case in cases["cases"].as_array().unwrap() {
        let rest = case[0].as_str().unwrap();
        let words: Vec<&str> = (case[1].as_array().unwrap().iter())
            .map(|w| w.as_str().unwrap())
            .collect();
        let split: Vec<&str> = (rest.split(h7_plugins_host::manifest::header_separator))
            .filter(|w| !w.is_empty())
            .collect();
        assert_eq!(split, words, "{rest:?}");
        let dir = tempfile::tempdir().unwrap();
        let plugin = dir.path().join("probe");
        std::fs::create_dir_all(&plugin).unwrap();
        let code = format!("--! permissions: run\n--! run:{rest}\nreturn {{}}\n");
        std::fs::write(plugin.join("init.luau"), code).unwrap();
        let m = h7_plugins_host::manifest::parse_dir(&plugin).unwrap();
        let got: std::collections::BTreeSet<String> = m
            .permissions
            .run
            .map(|r| r.items)
            .unwrap_or_default()
            .into_iter()
            .collect();
        let want: std::collections::BTreeSet<String> = (words.iter())
            .filter(|w| h7_plugins_host::manifest::program_name(w))
            .map(|w| w.to_string())
            .collect();
        assert_eq!(got, want, "{rest:?}");
        let bad = words
            .iter()
            .filter(|w| !h7_plugins_host::manifest::program_name(w))
            .count();
        assert_eq!(m.warnings.len(), bad, "{rest:?}: {:?}", m.warnings);
    }
}
