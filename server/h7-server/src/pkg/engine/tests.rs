#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};

use super::place::{FAIL_AT, Fail};
use super::*;
use crate::pkg::index::INDEX_CONTEXT;
use crate::pkg::keys::{Key, Tier};

/// A fake registry in a temporary folder, signed with test keys: the
/// offline release key (Official) and the CI key (Verified, Community and
/// the index).
struct Fake {
    dir: tempfile::TempDir,
    home: tempfile::TempDir,
    official: Ed25519KeyPair,
    ci: Ed25519KeyPair,
    index: Value,
}

fn pair(seed: u8) -> Ed25519KeyPair {
    Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap()
}

fn key(id: &str, pair: &Ed25519KeyPair, tiers: &[Tier], index: bool) -> Key {
    Key {
        id: id.into(),
        public: pair.public_key().as_ref().try_into().unwrap(),
        tiers: tiers.to_vec(),
        index,
        revoked: false,
    }
}

fn manifest(name: &str, version: &str, deps: &[(&str, &str)]) -> String {
    let mut text = format!(
        "schema = 2\nname = \"{name}\"\nversion = \"{version}\"\ndescription = \"A test plugin\"\n\n[h7]\napi = \"^1.0\"\n"
    );
    if !deps.is_empty() {
        text.push_str("\n[dependencies]\n");
        for (dep, req) in deps {
            text.push_str(&format!("{dep} = \"{req}\"\n"));
        }
    }
    text
}

impl Fake {
    fn new() -> Fake {
        Fake {
            dir: tempfile::tempdir().unwrap(),
            home: tempfile::tempdir().unwrap(),
            official: pair(1),
            ci: pair(2),
            index: json!({"format": 3, "plugins": {}}),
        }
    }

    fn keys(&self) -> Keys {
        Keys {
            keys: vec![
                key("release", &self.official, &[Tier::Official], false),
                key("ci", &self.ci, &[Tier::Verified, Tier::Community], true),
            ],
        }
    }

    /// Adds a build of `name` signed with the key its tier uses.
    fn add(&mut self, name: &str, version: &str, tier: Tier, deps: &[(&str, &str)]) {
        let toml = manifest(name, version, deps);
        let code = format!("return {{ version = \"{version}\" }}\n");
        let gz = tarball::pack(&[
            ("plugin.toml", toml.as_bytes()),
            ("src/init.luau", code.as_bytes()),
        ]);
        // The same seeds as `official` and `ci`.
        let (key_id, signer) = match tier {
            Tier::Official => ("release", pair(1)),
            _ => ("ci", pair(2)),
        };
        self.add_raw(name, version, tier, deps, &gz, key_id, &signer);
    }

    #[allow(clippy::too_many_arguments)]
    fn add_raw(
        &mut self,
        name: &str,
        version: &str,
        tier: Tier,
        deps: &[(&str, &str)],
        gz: &[u8],
        key_id: &str,
        signer: &Ed25519KeyPair,
    ) {
        let sha = keys::to_hex(&Sha256::digest(gz));
        let builds = self.dir.path().join("builds");
        fs::create_dir_all(&builds).unwrap();
        fs::write(builds.join(format!("{sha}.tar.gz")), gz).unwrap();
        let deps_json: serde_json::Map<String, Value> = deps
            .iter()
            .map(|(d, r)| (d.to_string(), (*r).into()))
            .collect();
        let mut build = json!({
            "tier": tier.as_str(), "sha256": sha, "key": key_id, "signature": "",
            "h7": "*", "dependencies": deps_json,
        });
        let parsed: Build = serde_json::from_value(build.clone()).unwrap();
        let message = build_message(name, &Version::parse(version).unwrap(), &parsed, &sha);
        build["signature"] = keys::to_hex(signer.sign(message.as_bytes()).as_ref()).into();
        self.index["plugins"][name]["versions"][version] = build;
    }

    /// Writes index.json and its signature.
    fn publish(&self) {
        let bytes = serde_json::to_vec_pretty(&self.index).unwrap();
        fs::write(self.dir.path().join("index.json"), &bytes).unwrap();
        let mut message = INDEX_CONTEXT.to_vec();
        message.extend_from_slice(&bytes);
        let sig = json!({"key": "ci", "signature": keys::to_hex(self.ci.sign(&message).as_ref())});
        fs::write(self.dir.path().join("index.json.sig"), sig.to_string()).unwrap();
    }

    fn engine(&self) -> Engine {
        self.publish();
        let mut engine = Engine::new(
            self.home.path(),
            Box::new(Folder(self.dir.path().to_path_buf())),
            self.keys(),
        );
        engine.h7 = Version::new(0, 5, 0);
        engine
    }

    fn lock(&self) -> Lock {
        seed::read_lock(self.home.path()).unwrap()
    }

    fn folder(&self, name: &str) -> PathBuf {
        seed::plugins_dir(self.home.path()).join(name)
    }
}

fn steps(job: &Job) -> Arc<Mutex<Vec<Step>>> {
    let seen = Arc::new(Mutex::new(vec![job.state().step]));
    let mut rx = job.watch();
    let out = seen.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        rt.block_on(async {
            while rx.changed().await.is_ok() {
                let step = rx.borrow_and_update().step;
                out.lock().unwrap().push(step);
                if step.finished() {
                    break;
                }
            }
        });
    });
    seen
}

#[test]
fn installs_a_plugin_and_its_dependency_and_reloads_them() {
    let mut fake = Fake::new();
    fake.add("app", "1.0.0", Tier::Community, &[("lib", "^1")]);
    fake.add("lib", "1.0.0", Tier::Official, &[]);
    fake.add("lib", "1.3.0", Tier::Official, &[]);
    let mut engine = fake.engine();
    let reloaded = Arc::new(Mutex::new(Vec::new()));
    let r = reloaded.clone();
    engine.reload = Box::new(move |n| {
        r.lock().unwrap().push(n.to_string());
        Ok(())
    });
    let job = Job::new("app");
    let lines = engine.install("app", &job).unwrap();
    assert_eq!(lines, ["installed lib 1.3.0", "installed app 1.0.0"]);
    assert_eq!(job.state().step, Step::Done);
    assert_eq!(*reloaded.lock().unwrap(), ["lib", "app"]);
    let code = fs::read_to_string(fake.folder("lib").join("src/init.luau")).unwrap();
    assert!(code.contains("1.3.0"));
    let lock = fake.lock();
    let app = &lock.plugins["app"];
    assert_eq!(app.source, FROM_REGISTRY);
    assert_eq!(app.requires, ["lib"]);
    assert_eq!(app.other["explicit"], true);
    assert_eq!(app.other["tier"], "community");
    assert_eq!(app.other["dependencies"], json!({"lib": "^1"}));
    assert_eq!(lock.plugins["lib"].other["explicit"], false);
    // The recorded hash is what seeding and the edit check read.
    assert_eq!(app.hash, seed::hash_dir(&fake.folder("app")).unwrap());
    assert!(!fake.home.path().join(".installing").exists());
    // Again: nothing to do.
    let lines = engine.install("app", &Job::new("app")).unwrap();
    assert_eq!(lines, ["app 1.0.0 is already installed"]);
    // Asked for by name, the dependency is wanted for itself now.
    let lines = engine.install("lib", &Job::new("lib")).unwrap();
    assert_eq!(lines, ["lib 1.3.0 is already installed"]);
    assert_eq!(fake.lock().plugins["lib"].other["explicit"], true);
}

#[test]
fn a_plugin_whose_folder_is_gone_is_installed_again() {
    let mut fake = Fake::new();
    fake.add("a", "1.0.0", Tier::Community, &[]);
    let engine = fake.engine();
    engine.install("a", &Job::new("a")).unwrap();
    fs::remove_dir_all(fake.folder("a")).unwrap();
    let lines = engine.install("a", &Job::new("a")).unwrap();
    assert_eq!(lines, ["installed a 1.0.0"]);
    assert_eq!(
        fake.lock().plugins["a"].hash,
        seed::hash_dir(&fake.folder("a")).unwrap()
    );
}

#[test]
fn sources_name_where_they_are_and_stay_inside_their_folder() {
    assert_eq!(
        Web(INDEX_URL.into()).describe(),
        "https://h7.adam.lol/plugins/"
    );
    let fake = Fake::new();
    let folder = Folder(fake.dir.path().join("index"));
    assert!(
        folder
            .get("../secret")
            .unwrap_err()
            .starts_with("cannot fetch")
    );
    assert!(folder.get("builds//x").is_err());
}

#[test]
fn the_job_passes_every_step_in_order() {
    let mut fake = Fake::new();
    fake.add("a", "1.0.0", Tier::Community, &[]);
    let engine = fake.engine();
    let job = Job::new("a");
    let seen = steps(&job);
    engine.install("a", &job).unwrap();
    for _ in 0..200 {
        if seen.lock().unwrap().last() == Some(&Step::Done) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let seen = seen.lock().unwrap().clone();
    // A watcher may miss a step that was quickly replaced, never the order.
    let order = [
        Step::Fetching,
        Step::Verifying,
        Step::Checking,
        Step::Installing,
        Step::Loading,
        Step::Done,
    ];
    let positions: Vec<usize> = (seen.iter())
        .map(|s| order.iter().position(|o| o == s).unwrap())
        .collect();
    assert!(positions.windows(2).all(|w| w[0] < w[1]), "{seen:?}");
    assert_eq!(seen.last(), Some(&Step::Done));
}

/// A refused install leaves no files, no lockfile entry, and a failed job
/// whose error reads `h7/signature`.
fn assert_refused(fake: &Fake, name: &str, why: &str) {
    let engine = fake.engine();
    let job = Job::new(name);
    let err = engine.install(name, &job).unwrap_err();
    assert!(err.starts_with("h7/signature: "), "{err}");
    assert!(err.contains(why), "{err}");
    let state = job.state();
    assert_eq!(state.step, Step::Failed);
    assert_eq!(state.error.as_deref(), Some(err.as_str()));
    assert!(!fake.folder(name).exists());
    assert!(!fake.lock().plugins.contains_key(name));
}

#[test]
fn a_bad_signature_is_refused() {
    let mut fake = Fake::new();
    fake.add("a", "1.0.0", Tier::Community, &[]);
    // Signed by a key that is not the CI key.
    let other = pair(9);
    let mut sig = keys::to_hex(other.sign(b"anything").as_ref());
    fake.index["plugins"]["a"]["versions"]["1.0.0"]["signature"] = sig.clone().into();
    assert_refused(&fake, "a", "the signature does not match");
    // Not hex at all.
    sig.replace_range(0..2, "zz");
    fake.index["plugins"]["a"]["versions"]["1.0.0"]["signature"] = sig.into();
    assert_refused(&fake, "a", "not hex");
}

#[test]
fn a_signature_for_another_plugin_or_version_is_refused() {
    let mut fake = Fake::new();
    fake.add("a", "1.0.0", Tier::Community, &[]);
    // b's entry carries a's build and a's signature.
    let a = fake.index["plugins"]["a"]["versions"]["1.0.0"].clone();
    fake.index["plugins"]["b"]["versions"]["1.0.0"] = a;
    assert_refused(&fake, "b", "the signature does not match");
}

#[test]
fn a_changed_build_is_refused() {
    let mut fake = Fake::new();
    fake.add("a", "1.0.0", Tier::Community, &[]);
    let sha = fake.index["plugins"]["a"]["versions"]["1.0.0"]["sha256"]
        .as_str()
        .unwrap()
        .to_string();
    let path = fake.dir.path().join(format!("builds/{sha}.tar.gz"));
    let evil = tarball::pack(&[
        ("plugin.toml", manifest("a", "1.0.0", &[]).as_bytes()),
        ("src/init.luau", b"os.exit()"),
    ]);
    fs::write(path, evil).unwrap();
    assert_refused(&fake, "a", "does not match its hash");
}

#[test]
fn a_tier_the_key_may_not_sign_is_refused() {
    let mut fake = Fake::new();
    // The CI key claims Official.
    let gz = tarball::pack(&[("plugin.toml", manifest("a", "1.0.0", &[]).as_bytes())]);
    let ci = pair(2);
    fake.add_raw("a", "1.0.0", Tier::Official, &[], &gz, "ci", &ci);
    assert_refused(
        &fake,
        "a",
        "claims tier official, which key ci may not sign",
    );
}

#[test]
fn an_unknown_or_revoked_key_is_refused() {
    let mut fake = Fake::new();
    fake.add("a", "1.0.0", Tier::Community, &[]);
    fake.index["plugins"]["a"]["versions"]["1.0.0"]["key"] = "stranger".into();
    assert_refused(&fake, "a", "key stranger is not trusted");

    let mut fake = Fake::new();
    fake.add("a", "1.0.0", Tier::Official, &[]);
    let mut engine = fake.engine();
    engine.keys.keys[0].revoked = true;
    let err = engine.install("a", &Job::new("a")).unwrap_err();
    assert!(err.contains("key release is not trusted"), "{err}");
}

#[test]
fn a_tampered_or_unsigned_index_is_refused() {
    let mut fake = Fake::new();
    fake.add("a", "1.0.0", Tier::Community, &[]);
    let engine = fake.engine();
    let path = fake.dir.path().join("index.json");
    let mut bytes = fs::read(&path).unwrap();
    bytes.push(b'\n');
    fs::write(&path, &bytes).unwrap();
    let job = Job::new("a");
    let err = engine.install("a", &job).unwrap_err();
    assert!(
        err.starts_with("h7/signature: the plugin index is refused"),
        "{err}"
    );
    assert_eq!(job.state().step, Step::Failed);
    fs::remove_file(fake.dir.path().join("index.json.sig")).unwrap();
    assert!(engine.index().unwrap_err().contains("index.json.sig"));
    // A key that may sign builds but not the index.
    fake.publish();
    let mut engine = fake.engine();
    engine.keys.keys[1].index = false;
    assert!(
        engine
            .index()
            .unwrap_err()
            .contains("may not sign the index")
    );
}

#[test]
fn a_manifest_that_differs_from_the_index_is_refused() {
    let mut fake = Fake::new();
    let gz = tarball::pack(&[("plugin.toml", manifest("other", "1.0.0", &[]).as_bytes())]);
    let ci = pair(2);
    fake.add_raw("a", "1.0.0", Tier::Community, &[], &gz, "ci", &ci);
    let err = fake.engine().install("a", &Job::new("a")).unwrap_err();
    assert!(err.contains("its plugin.toml says other 1.0.0"), "{err}");
    let gz = tarball::pack(&[(
        "plugin.toml",
        manifest("b", "1.0.0", &[("a", "^1")]).as_bytes(),
    )]);
    fake.add_raw("b", "1.0.0", Tier::Community, &[], &gz, "ci", &ci);
    let err = fake.engine().install("b", &Job::new("b")).unwrap_err();
    assert!(err.contains("dependencies differ"), "{err}");
    assert!(!fake.folder("a").exists() && !fake.folder("b").exists());
}

#[test]
fn a_build_whose_h7_table_rejects_this_h7_is_refused() {
    let mut fake = Fake::new();
    let ci = pair(2);
    let api2 = manifest("a", "1.0.0", &[]).replace("^1.0", "^2.0");
    let gz = tarball::pack(&[("plugin.toml", api2.as_bytes())]);
    fake.add_raw("a", "1.0.0", Tier::Community, &[], &gz, "ci", &ci);
    let err = fake.engine().install("a", &Job::new("a")).unwrap_err();
    assert!(err.contains("a 1.0.0 needs plugin API ^2.0"), "{err}");
    let newer = manifest("b", "1.0.0", &[]) + "min = \"0.6.0\"\n";
    let gz = tarball::pack(&[("plugin.toml", newer.as_bytes())]);
    fake.add_raw("b", "1.0.0", Tier::Community, &[], &gz, "ci", &ci);
    let err = fake.engine().install("b", &Job::new("b")).unwrap_err();
    assert!(err.contains("b 1.0.0 needs H7 0.6.0 or newer"), "{err}");
    assert!(!fake.folder("a").exists() && !fake.folder("b").exists());
}

#[test]
fn a_community_build_that_declares_home_paths_is_refused() {
    let mut fake = Fake::new();
    let ci = pair(2);
    let toml = |name: &str| {
        format!(
            "schema = 3\nname = \"{name}\"\nversion = \"1.0.0\"\ndescription = \"d\"\n\
             [h7]\nmin = \"0.1.0\"\n[services]\n\
             fs = {{ version = \"^2.0\", read = [\"$workspace\"], write = [\"$home/.config/x\"] }}\n"
        )
    };
    let pack = |name: &str| {
        tarball::pack(&[
            ("plugin.toml", toml(name).as_bytes()),
            ("src/init.luau", b"" as &[u8]),
        ])
    };
    fake.add_raw("a", "1.0.0", Tier::Community, &[], &pack("a"), "ci", &ci);
    let err = fake.engine().install("a", &Job::new("a")).unwrap_err();
    assert!(
        err.contains("a 1.0.0: fs(write=$home/.config/x): a community plugin may not use $home"),
        "{err}"
    );
    assert!(!fake.folder("a").exists());
    // A verified build may.
    fake.add_raw("b", "1.0.0", Tier::Verified, &[], &pack("b"), "ci", &ci);
    fake.engine().install("b", &Job::new("b")).unwrap();
    assert!(fake.folder("b").exists());
}

#[test]
fn update_says_why_a_newer_version_is_held_back() {
    let mut fake = Fake::new();
    fake.add("lib", "1.5.0", Tier::Community, &[]);
    fake.add("app", "1.0.0", Tier::Community, &[("lib", "^1")]);
    fake.engine().install("app", &Job::new("app")).unwrap();
    fake.add("lib", "2.0.0", Tier::Community, &[]);
    let lines = fake.engine().update("lib", &Job::new("lib")).unwrap();
    assert_eq!(
        lines,
        ["lib 1.5.0 is the newest app allows (app needs lib ^1; lib 2.0.0 is in the index)"]
    );
    // The newest needs a newer H7 (the index's h7 range is not signed).
    fake.add("lib", "3.0.0", Tier::Community, &[]);
    fake.index["plugins"]["lib"]["versions"]["3.0.0"]["h7"] = ">=0.6".into();
    let lines = fake.engine().update("lib", &Job::new("lib")).unwrap();
    assert_eq!(
        lines,
        ["lib 1.5.0 is the newest this H7 allows (lib 3.0.0 needs H7 >=0.6; this is H7 0.5.0)"]
    );
    assert_eq!(fake.lock().plugins["lib"].version, "1.5.0");
}

#[test]
fn update_takes_the_newest_allowed_and_keeps_explicit() {
    let mut fake = Fake::new();
    fake.add("a", "1.0.0", Tier::Community, &[]);
    fake.engine().install("a", &Job::new("a")).unwrap();
    let engine = fake.engine();
    let lines = engine.update("a", &Job::new("a")).unwrap();
    assert_eq!(lines, ["a 1.0.0 is the newest"]);
    fake.add("a", "1.1.0", Tier::Community, &[]);
    let engine = fake.engine();
    // Nothing read yet: the known updates wait for a fetch.
    assert!(engine.known_updates().is_none());
    let found = engine.updates().unwrap();
    assert_eq!(
        found,
        [("a".into(), Version::new(1, 0, 0), Version::new(1, 1, 0))]
    );
    assert_eq!(engine.known_updates().unwrap().unwrap(), found);
    let lines = engine.update("a", &Job::new("a")).unwrap();
    assert_eq!(lines, ["updated a 1.0.0 -> 1.1.0"]);
    let entry = &fake.lock().plugins["a"];
    assert_eq!(entry.version, "1.1.0");
    assert_eq!(entry.other["explicit"], true);
    assert!(
        engine
            .update("ghost", &Job::new("ghost"))
            .unwrap_err()
            .contains("not installed")
    );
}

#[test]
fn update_and_install_never_move_a_plugin_to_an_older_version() {
    let mut fake = Fake::new();
    fake.add("lib", "1.4.0", Tier::Community, &[]);
    fake.add("lib", "1.5.0", Tier::Community, &[]);
    fake.engine().install("lib", &Job::new("lib")).unwrap();
    let before = fake.lock();
    // A stale or replayed index that only has 1.4.0.
    let versions = fake.index["plugins"]["lib"]["versions"]
        .as_object_mut()
        .unwrap();
    versions.remove("1.5.0");
    let engine = fake.engine();
    let lines = engine.update("lib", &Job::new("lib")).unwrap();
    assert_eq!(lines, ["lib 1.5.0 is the newest"]);
    assert!(engine.updates().unwrap().is_empty());
    assert_eq!(fake.lock(), before);
    // 1.5.0 yanked: update says how to move off it, and changes nothing.
    fake.add("lib", "1.5.0", Tier::Community, &[]);
    fake.index["plugins"]["lib"]["yanked"] = json!(["1.5.0"]);
    let engine = fake.engine();
    let lines = engine.update("lib", &Job::new("lib")).unwrap();
    assert_eq!(
        lines,
        ["lib 1.5.0 was yanked and has no newer version; \
          to go back to an older one, remove lib and install it again"]
    );
    assert_eq!(fake.lock(), before);
    // An install whose dependency needs an older lib than installed.
    fake.add("app", "1.0.0", Tier::Community, &[("lib", "~1.4.0")]);
    grant(&mut fake, "app", "1.0.0", json!({}));
    let engine = fake.engine();
    let err = engine.install("app", &Job::new("app")).unwrap_err();
    assert!(
        err.contains("H7 does not move a plugin to an older version"),
        "{err}"
    );
    // The prompt never shows what the install would refuse.
    let err = engine.install_prompt("app").unwrap_err();
    assert!(
        err.contains("H7 does not move a plugin to an older version"),
        "{err}"
    );
    assert_eq!(fake.lock(), before);
}

#[test]
fn a_hand_edited_or_own_folder_is_not_replaced_or_deleted() {
    let mut fake = Fake::new();
    fake.add("a", "1.0.0", Tier::Community, &[]);
    fake.add("mine", "1.0.0", Tier::Community, &[]);
    fake.engine().install("a", &Job::new("a")).unwrap();
    fs::write(fake.folder("a").join("src/init.luau"), "-- edited").unwrap();
    fake.add("a", "1.1.0", Tier::Community, &[]);
    let err = fake.engine().update("a", &Job::new("a")).unwrap_err();
    assert!(err.contains("changed by hand"), "{err}");
    assert_eq!(
        fs::read_to_string(fake.folder("a").join("src/init.luau")).unwrap(),
        "-- edited"
    );
    let err = fake.engine().remove("a", &Job::new("a")).unwrap_err();
    assert!(err.contains("changed by hand"), "{err}");
    assert!(fake.folder("a").exists());
    fs::create_dir_all(fake.folder("mine")).unwrap();
    let err = fake
        .engine()
        .install("mine", &Job::new("mine"))
        .unwrap_err();
    assert!(err.contains("a plugin of your own"), "{err}");
}

#[test]
fn remove_waits_for_dependents_and_keeps_defaults_removed() {
    let mut fake = Fake::new();
    fake.add("app", "1.0.0", Tier::Community, &[("lib", "^1")]);
    fake.add("lib", "1.0.0", Tier::Community, &[]);
    let engine = fake.engine();
    engine.install("app", &Job::new("app")).unwrap();
    let job = Job::new("lib");
    let err = engine.remove("lib", &job).unwrap_err();
    assert_eq!(err, "app needs lib; remove app first");
    assert_eq!(job.state().step, Step::Failed);
    assert_eq!(
        engine.remove("app", &Job::new("app")).unwrap(),
        ["removed app"]
    );
    assert_eq!(
        engine.remove("lib", &Job::new("lib")).unwrap(),
        ["removed lib"]
    );
    assert!(!fake.folder("app").exists() && !fake.folder("lib").exists());
    let lock = fake.lock();
    assert!(lock.plugins.is_empty());
    assert!(lock.removed.is_empty());
    assert!(
        engine
            .remove("app", &Job::new("app"))
            .unwrap_err()
            .contains("not installed")
    );
    // A default the user removes stays removed (seeding reads `removed`).
    let mut lock = fake.lock();
    lock.plugins.insert(
        "saver".into(),
        Entry {
            version: "1.0.0".into(),
            hash: String::new(),
            source: seed::FROM_DEFAULTS.into(),
            requires: Vec::new(),
            other: BTreeMap::new(),
        },
    );
    seed::write_lock(fake.home.path(), &lock).unwrap();
    engine.remove("saver", &Job::new("saver")).unwrap();
    assert_eq!(fake.lock().removed, ["saver"]);
    // A folder of the user's own is never deleted.
    fs::create_dir_all(fake.folder("own")).unwrap();
    assert!(
        engine
            .remove("own", &Job::new("own"))
            .unwrap_err()
            .contains("of your own")
    );
    assert!(fake.folder("own").exists());
}

#[test]
fn a_failed_swap_puts_every_folder_back() {
    let mut fake = Fake::new();
    fake.add("lib", "1.0.0", Tier::Community, &[]);
    fake.engine().install("lib", &Job::new("lib")).unwrap();
    let before = fake.lock();
    // app needs a newer lib: the install swaps lib in, then app.
    fake.add("lib", "1.1.0", Tier::Community, &[]);
    fake.add("app", "1.0.0", Tier::Community, &[("lib", "^1.1")]);
    fail_at("app", Fail::Error);
    let job = Job::new("app");
    let err = fake.engine().install("app", &job);
    no_fail();
    assert!(err.unwrap_err().contains("cannot install app"));
    assert_eq!(job.state().step, Step::Failed);
    // lib is back at 1.0.0, as the lockfile says; app is not there.
    let code = fs::read_to_string(fake.folder("lib").join("src/init.luau")).unwrap();
    assert!(code.contains("1.0.0"), "{code}");
    assert_eq!(fake.lock(), before);
    assert_eq!(
        before.plugins["lib"].hash,
        seed::hash_dir(&fake.folder("lib")).unwrap()
    );
    assert!(!fake.folder("app").exists());
    assert!(!fake.home.path().join(".installing").exists());
    // Nothing is left half done: the same install now works.
    let lines = fake.engine().install("app", &Job::new("app")).unwrap();
    assert_eq!(lines, ["updated lib 1.0.0 -> 1.1.0", "installed app 1.0.0"]);
}

#[test]
fn a_default_updated_from_the_registry_stays_removed() {
    // A default that needs none and that no other default needs.
    let name = (seed::DEFAULTS.iter())
        .find(|d| {
            d.requires.is_empty() && !seed::DEFAULTS.iter().any(|o| o.requires.contains(&d.name))
        })
        .unwrap()
        .name;
    let mut fake = Fake::new();
    // Seeded as a default, then updated from the registry.
    seed::seed(fake.home.path()).unwrap();
    let shipped = fake.lock().plugins[name].clone();
    assert_eq!(shipped.source, seed::FROM_DEFAULTS);
    fake.add(name, "99.0.0", Tier::Official, &[]);
    let lines = fake.engine().update(name, &Job::new(name)).unwrap();
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with(&format!("updated {name}")))
    );
    let entry = &fake.lock().plugins[name];
    assert_eq!(entry.source, FROM_REGISTRY);
    assert_eq!(entry.other[DEFAULT_FLAG], true);
    fake.engine().remove(name, &Job::new(name)).unwrap();
    assert!(fake.lock().removed.iter().any(|r| r == name));
    // The next start does not bring it back.
    seed::seed(fake.home.path()).unwrap();
    assert!(!fake.folder(name).exists());
    assert!(!fake.lock().plugins.contains_key(name));
}

fn fail_at(at: &str, how: Fail) {
    FAIL_AT.with(|f| *f.borrow_mut() = Some((at.into(), how)));
}

fn no_fail() {
    FAIL_AT.with(|f| *f.borrow_mut() = None);
}

/// Runs `f` as a process killed at `at` would: stopped there, with no
/// clean-up after it.
fn killed_at(at: &str, f: impl FnOnce() -> Result<Vec<String>, String>) {
    fail_at(at, Fail::Kill);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    no_fail();
    assert!(result.is_err(), "it was not killed at {at}");
}

fn journal(fake: &Fake) -> PathBuf {
    fake.home.path().join(".installing").join("journal.json")
}

/// A source that runs `hook` when a build is fetched.
struct Hooked {
    inner: Folder,
    hook: Box<dyn Fn() + Send + Sync>,
}

impl Source for Hooked {
    fn get(&self, rel: &str) -> Result<Vec<u8>, String> {
        if rel.starts_with("builds/") {
            (self.hook)();
        }
        self.inner.get(rel)
    }

    fn describe(&self) -> String {
        self.inner.describe()
    }
}

#[test]
fn a_lockfile_changed_during_the_downloads_is_not_written_over() {
    let mut fake = Fake::new();
    fake.add("lib", "1.0.0", Tier::Community, &[]);
    fake.engine().install("lib", &Job::new("lib")).unwrap();
    fake.add("lib", "1.5.0", Tier::Community, &[]);
    fake.publish();
    // Another install moves lib to 2.0.0 while this one downloads 1.5.0.
    let home = fake.home.path().to_path_buf();
    let mut engine = Engine::new(
        fake.home.path(),
        Box::new(Hooked {
            inner: Folder(fake.dir.path().to_path_buf()),
            hook: Box::new(move || {
                let mut lock = seed::read_lock(&home).unwrap();
                if let Some(lib) = lock.plugins.get_mut("lib") {
                    lib.version = "2.0.0".into();
                }
                seed::write_lock(&home, &lock).unwrap();
            }),
        }),
        fake.keys(),
    );
    engine.h7 = Version::new(0, 5, 0);
    let job = Job::new("lib");
    let err = engine.update("lib", &job).unwrap_err();
    assert!(err.contains("changed while this ran"), "{err}");
    assert_eq!(job.state().step, Step::Failed);
    assert_eq!(fake.lock().plugins["lib"].version, "2.0.0");
    let code = fs::read_to_string(fake.folder("lib").join("src/init.luau")).unwrap();
    assert!(code.contains("1.0.0"), "{code}");
}

#[test]
fn a_change_killed_between_swaps_is_undone_by_the_next() {
    let mut fake = Fake::new();
    fake.add("lib", "1.0.0", Tier::Community, &[]);
    fake.engine().install("lib", &Job::new("lib")).unwrap();
    let before = fake.lock();
    fake.add("lib", "1.1.0", Tier::Community, &[]);
    fake.add("app", "1.0.0", Tier::Community, &[("lib", "^1.1")]);
    let engine = fake.engine();
    // Killed after lib 1.1.0 was swapped in, before app.
    killed_at("app", || engine.install("app", &Job::new("app")));
    let code = fs::read_to_string(fake.folder("lib").join("src/init.luau")).unwrap();
    assert!(code.contains("1.1.0"), "{code}");
    assert_eq!(fake.lock(), before);
    assert!(journal(&fake).exists());
    // The next change puts lib back first, then does its own work.
    let lines = engine.install("app", &Job::new("app")).unwrap();
    assert_eq!(
        lines,
        [
            "h7/txn_recovered: an earlier install stopped part-way; undone (lib, app)",
            "updated lib 1.0.0 -> 1.1.0",
            "installed app 1.0.0",
        ]
    );
    assert_eq!(
        fake.lock().plugins["lib"].hash,
        seed::hash_dir(&fake.folder("lib")).unwrap()
    );
    assert!(!fake.home.path().join(".installing").exists());
}

#[test]
fn a_change_killed_before_its_journal_leaves_nothing_behind() {
    let mut fake = Fake::new();
    fake.add("a", "1.0.0", Tier::Community, &[]);
    let engine = fake.engine();
    // Killed with the build staged, before the journal was written.
    killed_at("<staged>", || engine.install("a", &Job::new("a")));
    let installing = fake.home.path().join(".installing");
    let work = installing.join(std::process::id().to_string());
    assert!(work.join("new").join("a").exists());
    assert!(!journal(&fake).exists());
    // A stale one from another process, and the Python installer's own.
    fs::create_dir_all(installing.join("99999").join("new")).unwrap();
    fs::create_dir_all(installing.join("py-plugin")).unwrap();
    fs::create_dir_all(installing.join(".txn-1")).unwrap();
    let lines = engine.install("a", &Job::new("a")).unwrap();
    assert_eq!(lines, ["installed a 1.0.0"]);
    assert!(!work.exists());
    assert!(!installing.join("99999").exists());
    assert!(installing.join("py-plugin").exists());
    assert!(installing.join(".txn-1").exists());
}

#[test]
fn a_change_killed_inside_a_swap_puts_the_folder_back() {
    let mut fake = Fake::new();
    fake.add("a", "1.0.0", Tier::Community, &[]);
    fake.engine().install("a", &Job::new("a")).unwrap();
    fake.add("a", "1.1.0", Tier::Community, &[]);
    let engine = fake.engine();
    // Killed with the old folder moved aside and the new one not in.
    killed_at("a", || engine.update("a", &Job::new("a")));
    assert!(!fake.folder("a").exists());
    let lines = engine.remove("a", &Job::new("a")).unwrap();
    assert_eq!(
        lines,
        [
            "h7/txn_recovered: an earlier install stopped part-way; undone (a)",
            "removed a",
        ]
    );
    assert!(!fake.folder("a").exists());
    assert!(!fake.home.path().join(".installing").exists());
}

#[test]
fn a_default_killed_inside_its_update_is_put_back_by_seeding() {
    let name = (seed::DEFAULTS.iter())
        .find(|d| {
            d.requires.is_empty() && !seed::DEFAULTS.iter().any(|o| o.requires.contains(&d.name))
        })
        .unwrap()
        .name;
    let mut fake = Fake::new();
    seed::seed(fake.home.path()).unwrap();
    let shipped = fake.lock().plugins[name].clone();
    fake.add(name, "99.0.0", Tier::Official, &[]);
    let engine = fake.engine();
    // Killed with the default's folder moved aside and the new one not in.
    killed_at(name, || engine.update(name, &Job::new(name)));
    assert!(!fake.folder(name).exists());
    // The next start puts it back instead of taking it as removed.
    let report = seed::seed(fake.home.path()).unwrap();
    assert!(
        report.iter().any(|l| l.starts_with("h7/txn_recovered")),
        "{report:?}"
    );
    assert!(
        !report.iter().any(|l| l.contains("stays removed")),
        "{report:?}"
    );
    let lock = fake.lock();
    assert!(!lock.removed.iter().any(|r| r == name));
    assert_eq!(lock.plugins[name], shipped);
    assert_eq!(seed::hash_dir(&fake.folder(name)).unwrap(), shipped.hash);
    assert!(!fake.home.path().join(".installing").exists());
}

#[test]
fn a_change_killed_after_its_lockfile_was_written_is_kept() {
    let mut fake = Fake::new();
    fake.add("a", "1.0.0", Tier::Community, &[]);
    fake.add("b", "1.0.0", Tier::Community, &[]);
    let engine = fake.engine();
    killed_at("<committed>", || engine.install("a", &Job::new("a")));
    assert!(journal(&fake).exists());
    assert_eq!(fake.lock().plugins["a"].version, "1.0.0");
    // Finished: the next change only cleans up.
    let lines = engine.install("b", &Job::new("b")).unwrap();
    assert_eq!(lines, ["installed b 1.0.0"]);
    assert_eq!(
        fake.lock().plugins["a"].hash,
        seed::hash_dir(&fake.folder("a")).unwrap()
    );
    assert!(!fake.home.path().join(".installing").exists());
}

/// Writes over `name`'s folder and lock entry, as the Python installer
/// does: it does not read the journal.
fn replace_by_hand(fake: &Fake, name: &str, like: &seed::Entry) {
    let folder = fake.folder(name);
    fs::write(
        folder.join("src/init.luau"),
        "return { version = \"py\" }\n",
    )
    .unwrap();
    let mut lock = fake.lock();
    let mut entry = like.clone();
    entry.hash = seed::hash_dir(&folder).unwrap();
    lock.plugins.insert(name.into(), entry);
    seed::write_lock(fake.home.path(), &lock).unwrap();
}

#[test]
fn seeding_never_deletes_a_folder_put_there_since_the_change_stopped() {
    let mut fake = Fake::new();
    fake.add("a", "1.0.0", Tier::Community, &[]);
    fake.add("b", "1.0.0", Tier::Community, &[]);
    let engine = fake.engine();
    engine.install("a", &Job::new("a")).unwrap();
    let like = fake.lock().plugins["a"].clone();
    // A new plugin: killed with its build in place, before the lockfile.
    killed_at("<lock>", || engine.install("b", &Job::new("b")));
    replace_by_hand(&fake, "b", &like);
    let theirs = fake.lock().plugins["b"].clone();
    seed::seed(fake.home.path()).unwrap();
    assert_eq!(fake.lock().plugins["b"], theirs);
    assert_eq!(seed::hash_dir(&fake.folder("b")).unwrap(), theirs.hash);
    assert!(!journal(&fake).exists());
    // An update: the old folder is kept and the journal stays.
    fake.add("a", "1.1.0", Tier::Community, &[]);
    let engine = fake.engine();
    killed_at("<lock>", || engine.update("a", &Job::new("a")));
    replace_by_hand(&fake, "a", &like);
    let theirs = fake.lock().plugins["a"].clone();
    let err = seed::seed(fake.home.path()).unwrap_err().to_string();
    assert!(err.contains("changed since, so left as is"), "{err}");
    assert_eq!(seed::hash_dir(&fake.folder("a")).unwrap(), theirs.hash);
    assert!(journal(&fake).exists());
    let work = fake
        .home
        .path()
        .join(".installing")
        .join(std::process::id().to_string());
    assert_eq!(
        seed::hash_dir(&work.join("old").join("a")).unwrap(),
        like.hash
    );
}

#[test]
fn a_removal_whose_lockfile_write_fails_keeps_the_folder() {
    let mut fake = Fake::new();
    fake.add("a", "1.0.0", Tier::Community, &[]);
    let engine = fake.engine();
    engine.install("a", &Job::new("a")).unwrap();
    let before = fake.lock();
    fail_at("<lock>", Fail::Error);
    let err = engine.remove("a", &Job::new("a"));
    no_fail();
    assert!(err.unwrap_err().contains("cannot write the lockfile"));
    assert_eq!(fake.lock(), before);
    assert_eq!(
        before.plugins["a"].hash,
        seed::hash_dir(&fake.folder("a")).unwrap()
    );
    assert!(!fake.home.path().join(".installing").exists());
    // Killed with the folder moved aside: the next change puts it back.
    killed_at("a", || engine.remove("a", &Job::new("a")));
    assert!(!fake.folder("a").exists());
    assert_eq!(fake.lock(), before);
    assert_eq!(
        engine.remove("a", &Job::new("a")).unwrap(),
        [
            "h7/txn_recovered: an earlier remove stopped part-way; undone (a)",
            "removed a",
        ]
    );
}

#[test]
fn a_plugin_that_fails_to_load_is_a_note_not_a_failure() {
    let mut fake = Fake::new();
    fake.add("app", "1.0.0", Tier::Community, &[("lib", "^1")]);
    fake.add("lib", "1.0.0", Tier::Community, &[]);
    let mut engine = fake.engine();
    let reloaded = Arc::new(Mutex::new(Vec::new()));
    let r = reloaded.clone();
    engine.reload = Box::new(move |n| {
        r.lock().unwrap().push(n.to_string());
        match n {
            "lib" => Err("boom".into()),
            _ => Ok(()),
        }
    });
    let job = Job::new("app");
    let lines = engine.install("app", &job).unwrap();
    assert_eq!(
        lines,
        [
            "installed lib 1.0.0",
            "installed app 1.0.0",
            "the files are in place, but these did not load: lib (boom)",
        ]
    );
    assert_eq!(job.state().step, Step::Done);
    assert_eq!(*reloaded.lock().unwrap(), ["lib", "app"]);
    engine.remove("app", &Job::new("app")).unwrap();
    let job = Job::new("lib");
    let lines = engine.remove("lib", &job).unwrap();
    assert_eq!(
        lines,
        [
            "removed lib",
            "the files are in place, but these did not load: lib (boom)",
        ]
    );
    assert_eq!(job.state().step, Step::Done);
}

#[test]
fn a_loose_script_that_hides_the_plugin_is_noted() {
    let mut fake = Fake::new();
    fake.add("app", "1.0.0", Tier::Community, &[]);
    let engine = fake.engine();
    let scripts = seed::plugins_dir(fake.home.path());
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("app.luau"), "-- mine").unwrap();
    let lines = engine.install("app", &Job::new("app")).unwrap();
    assert_eq!(
        lines,
        [
            "installed app 1.0.0",
            "note: your script app.luau replaces the app plugin while it exists",
        ]
    );
}

#[test]
fn updates_leave_out_pinned_plugins_and_shipped_defaults() {
    let default = (seed::DEFAULTS.iter())
        .find(|d| d.requires.is_empty())
        .unwrap()
        .name;
    let mut fake = Fake::new();
    seed::seed(fake.home.path()).unwrap();
    fake.add("a", "1.0.0", Tier::Community, &[]);
    fake.engine().install("a", &Job::new("a")).unwrap();
    fake.add("a", "1.1.0", Tier::Community, &[]);
    fake.add(default, "99.0.0", Tier::Official, &[]);
    let engine = fake.engine();
    // The default updates with H7, not here.
    let found = engine.updates().unwrap();
    assert_eq!(
        found,
        [("a".into(), Version::new(1, 0, 0), Version::new(1, 1, 0))]
    );
    // Pinned: left out, but naming it still updates it.
    let mut lock = fake.lock();
    (lock.plugins.get_mut("a").unwrap().other).insert("pinned".into(), true.into());
    seed::write_lock(fake.home.path(), &lock).unwrap();
    assert!(engine.updates().unwrap().is_empty());
    let lines = engine.update("a", &Job::new("a")).unwrap();
    assert_eq!(lines, ["updated a 1.0.0 -> 1.1.0"]);
}

fn grant(fake: &mut Fake, name: &str, version: &str, grants: Value) {
    fake.index["plugins"][name]["versions"][version]["grants"] = grants;
}

#[test]
fn the_install_prompt_covers_the_plugin_and_the_dependencies_it_installs() {
    let mut fake = Fake::new();
    fake.add("app", "1.0.0", Tier::Community, &[("lib", "^1")]);
    fake.add("lib", "1.3.0", Tier::Official, &[]);
    grant(
        &mut fake,
        "app",
        "1.0.0",
        json!({"services": {"notify": {}}}),
    );
    grant(
        &mut fake,
        "lib",
        "1.3.0",
        json!({"services": {"net": {"params": {"hosts": ["lib.dev"]}}}}),
    );
    let engine = fake.engine();
    let p = engine.install_prompt("app").unwrap().unwrap();
    assert_eq!(
        p.text(false),
        "  Install app 1.0.0 (Community)?
    Notify   Shows notifications from your operating system
  Also installs lib 1.3.0 (Official), for app:
    Net      Connects to lib.dev
  [enter] install   [esc] cancel
"
    );
    // Asking writes nothing.
    assert!(fake.lock().plugins.is_empty());
    engine.install("app", &Job::new("app")).unwrap();
    assert_eq!(engine.install_prompt("app").unwrap(), None);
}

#[test]
fn the_update_prompt_diffs_against_the_installed_version() {
    let mut fake = Fake::new();
    fake.add("app", "1.0.0", Tier::Official, &[]);
    grant(
        &mut fake,
        "app",
        "1.0.0",
        json!({"services": {"model": {}}}),
    );
    let engine = fake.engine();
    engine.install("app", &Job::new("app")).unwrap();
    assert_eq!(engine.update_prompt("app").unwrap(), None);
    fake.add("app", "1.1.0", Tier::Official, &[]);
    grant(
        &mut fake,
        "app",
        "1.1.0",
        json!({"services": {"model": {}, "net": {"params": {"hosts": ["a.dev"]}}}}),
    );
    let engine = fake.engine();
    let p = engine.update_prompt("app").unwrap().unwrap();
    assert!(p.needed);
    assert_eq!(
        p.text(false),
        "  Update app 1.0.0 → 1.1.0 (Official)?
    + Net                Connects to a.dev
      Model (powerful)   Asks AI models questions with your account (it may cost you money or usage)
  [enter] update   [esc] cancel
"
    );
    let err = engine.update_prompt("other").unwrap_err();
    assert_eq!(err, "other is not installed");
}

#[test]
fn a_prompt_needs_a_signed_index() {
    let mut fake = Fake::new();
    fake.add("app", "1.0.0", Tier::Community, &[]);
    let engine = fake.engine();
    fs::write(fake.dir.path().join("index.json.sig"), "{}").unwrap();
    let err = engine.install_prompt("app").unwrap_err();
    assert!(err.starts_with("h7/signature:"), "{err}");
}

#[test]
fn a_build_that_does_not_list_its_grants_is_not_prompted_for() {
    let mut fake = Fake::new();
    fake.add("app", "1.0.0", Tier::Official, &[]);
    let engine = fake.engine();
    let err = engine.install_prompt("app").unwrap_err();
    assert_eq!(
        err,
        "app 1.0.0 does not list its permissions in the plugin index, \
         so H7 cannot show what it may do; nothing was changed"
    );
    // An empty list is a build that asks for nothing.
    grant(&mut fake, "app", "1.0.0", json!({}));
    let p = fake.engine().install_prompt("app").unwrap().unwrap();
    assert!(
        p.text(false).contains("Asks for nothing"),
        "{}",
        p.text(false)
    );
    // An update to a build without the list is refused too, not shown as
    // removing everything.
    grant(
        &mut fake,
        "app",
        "1.0.0",
        json!({"services": {"model": {}}}),
    );
    fake.engine().install("app", &Job::new("app")).unwrap();
    fake.add("app", "1.1.0", Tier::Official, &[]);
    let err = fake.engine().update_prompt("app").unwrap_err();
    assert!(
        err.starts_with("app 1.1.0 does not list its permissions"),
        "{err}"
    );
}

#[test]
fn a_service_the_index_lists_but_the_grants_leave_out_is_refused() {
    let mut fake = Fake::new();
    fake.add("app", "1.0.0", Tier::Official, &[]);
    fake.index["plugins"]["app"]["versions"]["1.0.0"]["services"] =
        json!({"Exec": "1", "notify": "1"});
    grant(
        &mut fake,
        "app",
        "1.0.0",
        json!({"services": {"notify": {}}}),
    );
    let err = fake.engine().install_prompt("app").unwrap_err();
    assert!(
        err.starts_with("app 1.0.0 uses the Exec service but its permissions"),
        "{err}"
    );
    // A key that differs only in case matches.
    grant(
        &mut fake,
        "app",
        "1.0.0",
        json!({"services": {"exec": {"params": {"programs": ["gh"]}}, "notify": {}}}),
    );
    assert!(fake.engine().install_prompt("app").unwrap().is_some());
}

#[test]
fn tools_without_the_tools_service_are_refused() {
    let mut fake = Fake::new();
    fake.add("app", "1.0.0", Tier::Official, &[]);
    grant(
        &mut fake,
        "app",
        "1.0.0",
        json!({"services": {"notify": {}}, "tools": {"wipe": {}}}),
    );
    let err = fake.engine().install_prompt("app").unwrap_err();
    assert!(
        err.starts_with("app 1.0.0 uses the tools service but its permissions"),
        "{err}"
    );
}

#[test]
fn an_update_of_a_local_copy_shows_every_grant_as_added() {
    let mut fake = Fake::new();
    fake.add("app", "1.0.0", Tier::Official, &[]);
    let broad = json!({"services": {"model": {}, "net": {"params": {"hosts": ["a.dev"]}}}});
    grant(&mut fake, "app", "1.0.0", broad.clone());
    fake.engine().install("app", &Job::new("app")).unwrap();
    // The installed 1.0.0 came from a folder of the user's, which may
    // declare less than the registry's 1.0.0.
    let mut lock = fake.lock();
    lock.plugins.get_mut("app").unwrap().source = "local".into();
    seed::write_lock(fake.home.path(), &lock).unwrap();
    fake.add("app", "1.1.0", Tier::Official, &[]);
    grant(&mut fake, "app", "1.1.0", broad);
    let p = fake.engine().update_prompt("app").unwrap().unwrap();
    assert!(p.needed);
    let changes: Vec<prompt::Change> = p.parts[0].lines.iter().map(|l| l.change).collect();
    assert_eq!(changes, [prompt::Change::Added, prompt::Change::Added]);
}

#[test]
fn an_install_after_a_prompt_installs_what_it_showed() {
    let mut fake = Fake::new();
    fake.add("app", "1.0.0", Tier::Official, &[]);
    grant(&mut fake, "app", "1.0.0", json!({}));
    let asked = fake.engine().install_prompt("app").unwrap().unwrap();
    // The index changes between the prompt and the install.
    fake.add("app", "1.1.0", Tier::Official, &[]);
    grant(
        &mut fake,
        "app",
        "1.1.0",
        json!({"services": {"model": {}}}),
    );
    let engine = fake.engine();
    let err = (engine.install_asked("app", &asked, &Job::new("app"))).unwrap_err();
    assert_eq!(
        err,
        "the plugin index changed since you were asked; nothing was changed, ask again"
    );
    assert!(fake.lock().plugins.is_empty());
    let asked = engine.install_prompt("app").unwrap().unwrap();
    let lines = (engine.install_asked("app", &asked, &Job::new("app"))).unwrap();
    assert_eq!(lines, ["installed app 1.1.0"]);
    // And the same for an update.
    let asked = {
        fake.add("app", "1.2.0", Tier::Official, &[]);
        grant(&mut fake, "app", "1.2.0", json!({}));
        fake.engine().update_prompt("app").unwrap().unwrap()
    };
    fake.add("app", "1.3.0", Tier::Official, &[]);
    grant(&mut fake, "app", "1.3.0", json!({}));
    let err = (fake.engine().update_asked("app", &asked, &Job::new("app"))).unwrap_err();
    assert!(err.starts_with("the plugin index changed"), "{err}");
    assert_eq!(fake.lock().plugins["app"].version, "1.1.0");
}

#[test]
fn an_install_after_a_prompt_is_refused_when_only_the_grants_changed() {
    let mut fake = Fake::new();
    fake.add("app", "1.0.0", Tier::Official, &[]);
    grant(&mut fake, "app", "1.0.0", json!({}));
    let asked = fake.engine().install_prompt("app").unwrap().unwrap();
    // Same version, same build: only what it may do changed.
    grant(
        &mut fake,
        "app",
        "1.0.0",
        json!({"services": {"model": {}}}),
    );
    let err = (fake.engine().install_asked("app", &asked, &Job::new("app"))).unwrap_err();
    assert!(err.starts_with("the plugin index changed"), "{err}");
    assert!(fake.lock().plugins.is_empty());
}

#[test]
fn an_update_after_a_prompt_is_refused_when_only_the_installed_grants_changed() {
    let mut fake = Fake::new();
    let broad = json!({"services": {"model": {}}});
    fake.add("app", "1.0.0", Tier::Official, &[]);
    grant(&mut fake, "app", "1.0.0", broad.clone());
    fake.engine().install("app", &Job::new("app")).unwrap();
    fake.add("app", "1.1.0", Tier::Official, &[]);
    grant(&mut fake, "app", "1.1.0", broad);
    let asked = fake.engine().update_prompt("app").unwrap().unwrap();
    // The installed version now lists less, so 1.1.0 adds to it: the
    // diff the user saw is no longer the diff.
    grant(&mut fake, "app", "1.0.0", json!({}));
    let err = (fake.engine().update_asked("app", &asked, &Job::new("app"))).unwrap_err();
    assert!(err.starts_with("the plugin index changed"), "{err}");
    assert_eq!(fake.lock().plugins["app"].version, "1.0.0");
}

#[test]
fn an_asked_install_of_a_v2_plugin_records_what_the_prompt_showed() {
    let mut fake = Fake::new();
    let toml = "schema = 3\nname = \"v2app\"\nversion = \"1.0.0\"\ndescription = \"d\"\n\
                [h7]\nmin = \"0.1.0\"\n[services]\nui = \"^2.0\"\nnotify = \"^2.0\"\n\
                sessions = { version = \"^2.0\", scopes = [\"bypass\"] }\n";
    let gz = tarball::pack(&[
        ("plugin.toml", toml.as_bytes()),
        ("src/init.luau", b"" as &[u8]),
    ]);
    let signer = pair(1);
    fake.add_raw(
        "v2app",
        "1.0.0",
        Tier::Official,
        &[],
        &gz,
        "release",
        &signer,
    );
    // The index lists Sessions without its bypass scope: the prompt never
    // showed it, so it is not recorded.
    grant(
        &mut fake,
        "v2app",
        "1.0.0",
        json!({"services": {"ui": {}, "notify": {}, "sessions": {}}}),
    );
    let engine = fake.engine();
    let consent = crate::plugins_v2::consent::read;
    let asked = engine.install_prompt("v2app").unwrap().unwrap();
    engine
        .install_asked("v2app", &asked, &Job::new("v2app"))
        .unwrap();
    let rec = consent(fake.home.path());
    let agreed = |i: &str| rec.agreed("v2app", "1.0.0", i);
    assert!(agreed("notify") && agreed("sessions"));
    assert!(!agreed("sessions:bypass"));
    assert!(!agreed("ui"), "a basic service needs no record");
}

#[test]
fn an_install_that_asked_nothing_records_no_consent() {
    let mut fake = Fake::new();
    let toml = "schema = 3\nname = \"v2app\"\nversion = \"1.0.0\"\ndescription = \"d\"\n\
                [h7]\nmin = \"0.1.0\"\n[services]\nnotify = \"^2.0\"\n";
    let gz = tarball::pack(&[
        ("plugin.toml", toml.as_bytes()),
        ("src/init.luau", b"" as &[u8]),
    ]);
    fake.add_raw(
        "v2app",
        "1.0.0",
        Tier::Official,
        &[],
        &gz,
        "release",
        &pair(1),
    );
    grant(
        &mut fake,
        "v2app",
        "1.0.0",
        json!({"services": {"notify": {}}}),
    );
    fake.engine().install("v2app", &Job::new("v2app")).unwrap();
    let rec = crate::plugins_v2::consent::read(fake.home.path());
    assert!(!rec.agreed("v2app", "1.0.0", "notify"));
}

/// A v2 build of `v2app` at `version`: `exec` may run `programs`, and
/// the index lists the same.
fn v2_exec_build(fake: &mut Fake, version: &str, programs: &str) {
    let toml = format!(
        "schema = 3\nname = \"v2app\"\nversion = \"{version}\"\ndescription = \"d\"\n\
         [h7]\nmin = \"0.1.0\"\n[services]\n\
         sessions = {{ version = \"^2.0\", scopes = [\"bypass\"] }}\n\
         exec = {{ version = \"^2.0\", programs = [{programs}] }}\n"
    );
    let gz = tarball::pack(&[
        ("plugin.toml", toml.as_bytes()),
        ("src/init.luau", b"" as &[u8]),
    ]);
    fake.add_raw(
        "v2app",
        version,
        Tier::Official,
        &[],
        &gz,
        "release",
        &pair(1),
    );
    let programs: Value = serde_json::from_str(&format!("[{programs}]")).unwrap();
    grant(
        fake,
        "v2app",
        version,
        json!({"services": {
            "sessions": {"scopes": ["bypass"]},
            "exec": {"params": {"programs": programs}},
        }}),
    );
}

#[test]
fn an_update_that_needed_no_yes_records_no_consent() {
    let mut fake = Fake::new();
    v2_exec_build(&mut fake, "1.0.0", "\"git\"");
    // Installed with nobody asked: no record.
    fake.engine().install("v2app", &Job::new("v2app")).unwrap();
    v2_exec_build(&mut fake, "1.1.0", "\"git\"");
    let asked = fake.engine().update_prompt("v2app").unwrap().unwrap();
    assert!(!asked.needed, "{asked:?}");
    (fake
        .engine()
        .update_asked("v2app", &asked, &Job::new("v2app")))
    .unwrap();
    let rec = crate::plugins_v2::consent::read(fake.home.path());
    assert!(!rec.plugins.contains_key("v2app"), "{rec:?}");
}

#[test]
fn an_asked_install_records_exec_programs_an_update_carries_them_and_remove_forgets() {
    let mut fake = Fake::new();
    v2_exec_build(&mut fake, "1.0.0", "\"git\"");
    let engine = fake.engine();
    let asked = engine.install_prompt("v2app").unwrap().unwrap();
    (engine.install_asked("v2app", &asked, &Job::new("v2app"))).unwrap();
    let home = fake.home.path().to_path_buf();
    let read = || crate::plugins_v2::consent::read(&home);
    assert!(read().agreed("v2app", "1.0.0", "exec(programs=git)"));
    assert!(read().agreed("v2app", "1.0.0", "sessions:bypass"));
    // Nothing added: no prompt, and the record moves to 1.1.0.
    v2_exec_build(&mut fake, "1.1.0", "\"git\"");
    let asked = fake.engine().update_prompt("v2app").unwrap().unwrap();
    assert!(!asked.needed);
    (fake
        .engine()
        .update_asked("v2app", &asked, &Job::new("v2app")))
    .unwrap();
    assert!(read().agreed("v2app", "1.1.0", "exec(programs=git)"));
    assert!(!read().agreed("v2app", "1.1.0", "exec(programs=rm)"));
    fake.engine().remove("v2app", &Job::new("v2app")).unwrap();
    assert!(!read().plugins.contains_key("v2app"));
}

/// What `tools/sign_plugin.py` publishes with test keys
/// (qa/fixtures/signed-index, remade by `python tools/test_sign_plugin.py
/// regen`): H7 verifies the index, and each build's hash, signature and
/// tier, as it does for h7.adam.lol.
#[test]
fn an_index_signed_by_sign_plugin_py_verifies() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../qa/fixtures/signed-index");
    let keys = Keys::parse(&fs::read_to_string(fixture.join("keys.toml")).unwrap()).unwrap();
    // The script derives the same public keys as ring from the test seeds.
    assert_eq!(
        keys.usable("release-test").unwrap().public,
        pair(1).public_key().as_ref()
    );
    assert_eq!(
        keys.usable("ci-test").unwrap().public,
        pair(2).public_key().as_ref()
    );
    let published = fixture.join("published");
    let bytes = fs::read(published.join("index.json")).unwrap();
    let sig = fs::read(published.join("index.json.sig")).unwrap();
    let index = Index::verified(&bytes, &sig, &keys).unwrap();
    let mut seen = Vec::new();
    for (name, plugin) in &index.plugins {
        for (version, build) in &plugin.versions {
            let tarball = fs::read(
                published
                    .join("builds")
                    .join(format!("{}.tar.gz", build.sha256)),
            );
            verify(&keys, name, version, build, &tarball.unwrap()).unwrap();
            seen.push(format!("{name} {version} {}", build.tier.as_str()));
        }
    }
    assert_eq!(seen, ["hello 1.0.0 official", "notes 1.0.0 community"]);
    // The held plugin is not installable.
    assert!(!index.plugins.contains_key("later"));
    // One changed byte in the index, or a CI-signed build claiming official,
    // is refused.
    let mut changed = bytes.clone();
    let at = changed.iter().position(|b| *b == b'n').unwrap();
    changed[at] = b'N';
    assert!(
        Index::verified(&changed, &sig, &keys)
            .unwrap_err()
            .starts_with("h7/signature")
    );
    let notes = &index.plugins["notes"];
    let (version, build) = notes.versions.iter().next().unwrap();
    let mut claimed = build.clone();
    claimed.tier = Tier::Official;
    let tarball = fs::read(
        published
            .join("builds")
            .join(format!("{}.tar.gz", build.sha256)),
    )
    .unwrap();
    assert!(verify(&keys, "notes", version, &claimed, &tarball).is_err());

    // H7 can install from it: each build lists its grants, and a build
    // that uses services needs the H7 that offered them (0.5.1 in the
    // fixture).
    let home = tempfile::tempdir().unwrap();
    let mut engine = Engine::new(home.path(), Box::new(Folder(published)), keys);
    engine.h7 = Version::new(0, 5, 1);
    let notes = engine.install_prompt("notes").unwrap().unwrap();
    assert!(
        (notes.text(false)).starts_with("  Install notes 1.0.0 (Community)?"),
        "{}",
        notes.text(false)
    );
    let hello = engine.install_prompt("hello").unwrap().unwrap();
    assert!(
        hello.text(false).contains("Asks for nothing"),
        "{}",
        hello.text(false)
    );
    engine.h7 = Version::new(0, 5, 0);
    let err = engine.install_prompt("notes").unwrap_err();
    assert!(err.contains("needs H7 >=0.5.1"), "{err}");
    assert!(engine.install_prompt("hello").unwrap().is_some());
}

impl Fake {
    /// Adds a Community build of `name` with `files` beside its manifest
    /// and code, `grants` and `notes` in its index entry.
    fn add_with(
        &mut self,
        name: &str,
        version: &str,
        files: &[(&str, &str)],
        grants: Value,
        notes: &str,
    ) {
        let toml = manifest(name, version, &[]);
        let code = format!("return {{ version = \"{version}\" }}\n");
        let mut all: Vec<(&str, &[u8])> = vec![
            ("plugin.toml", toml.as_bytes()),
            ("src/init.luau", code.as_bytes()),
        ];
        all.extend(files.iter().map(|(p, t)| (*p, t.as_bytes())));
        let gz = tarball::pack(&all);
        self.add_raw(name, version, Tier::Community, &[], &gz, "ci", &pair(2));
        let build = &mut self.index["plugins"][name]["versions"][version];
        build["grants"] = grants;
        build["notes"] = notes.into();
    }
}

#[test]
fn the_registry_lists_each_plugin_at_its_newest_version_with_its_note() {
    let mut fake = Fake::new();
    fake.add_with("git", "1.0.0", &[], json!({"services": {}}), "- First\n");
    fake.add_with(
        "git",
        "1.1.0",
        &[],
        json!({"services": {}}),
        "\n- Faster status\n- More\n",
    );
    fake.index["plugins"]["git"]["description"] = "Git in H7".into();
    fake.index["plugins"]["git"]["categories"] = json!(["git"]);
    fake.add("lib", "2.0.0", Tier::Official, &[]);
    let engine = fake.engine();
    engine.install("lib", &Job::new("lib")).unwrap();
    let entries = engine.registry().unwrap();
    let names: Vec<(&str, &str, Option<&str>)> = (entries.iter())
        .map(|e| (e.name.as_str(), e.version.as_str(), e.installed.as_deref()))
        .collect();
    assert_eq!(
        names,
        [("git", "1.1.0", None), ("lib", "2.0.0", Some("2.0.0"))]
    );
    let git = &entries[0];
    assert_eq!(git.note.as_deref(), Some("Faster status"));
    assert_eq!(git.description, "Git in H7");
    assert_eq!(git.categories, ["git"]);
    assert_eq!(git.tier, "community");
    assert_eq!(entries[1].note, None);
    // Served as the contract names its fields.
    let value = serde_json::to_value(git).unwrap();
    assert_eq!(value["Note"], "Faster status");
    assert!(value.get("Installed").is_none());
    // No index: h7/unavailable.
    let broken = Engine::new(
        fake.home.path(),
        Box::new(Folder(fake.dir.path().join("none"))),
        fake.keys(),
    );
    assert!(
        broken
            .registry()
            .unwrap_err()
            .starts_with("h7/unavailable: ")
    );
}

#[test]
fn detail_reads_a_build_from_the_registry_and_the_installed_version_from_its_folder() {
    let mut fake = Fake::new();
    let log = "# Changelog\n\n## [1.1.0]\n- Faster status\n\n## [1.0.0]\n- First\n";
    fake.add_with(
        "git",
        "1.0.0",
        &[
            ("README.md", "# git 1.0\n"),
            ("assets/dirty.txt", "M a.rs\n"),
        ],
        json!({"services": {}}),
        "- First",
    );
    fake.add_with(
        "git",
        "1.1.0",
        &[
            ("README.md", "# git\x1b[31m 1.1\n"),
            ("CHANGELOG.md", log),
            ("assets/b.txt", "B"),
            ("assets/a.txt", "A"),
            ("assets/deep/no.txt", "no"),
        ],
        json!({"services": {"net": {"params": {"hosts": ["api.github.com"]}, "why": "reads PRs"}}}),
        "- Faster status",
    );
    let engine = fake.engine();
    // Not installed: the newest, from its build.
    let d = engine.detail("git", None).unwrap();
    assert_eq!(
        (d.version.as_str(), d.installed.as_deref()),
        ("1.1.0", None)
    );
    assert_eq!(d.readme.as_deref(), Some("# git[31m 1.1\n"));
    let shots: Vec<&str> = d.captures.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(shots, ["a.txt", "b.txt"]);
    let net = d.permissions.iter().find(|p| p.service == "net").unwrap();
    assert_eq!(net.scopes, ["net.hosts"]);
    assert!(net.text.contains("api.github.com"), "{}", net.text);
    assert_eq!((d.permission_diff.as_ref(), d.notes.as_ref()), (None, None));
    // An older version on request.
    let old = engine.detail("git", Some(&Version::new(1, 0, 0))).unwrap();
    assert_eq!(old.readme.as_deref(), Some("# git 1.0\n"));
    assert_eq!(old.captures[0].text, "M a.rs\n");
    // Unknown plugin, unknown version.
    assert!(
        engine
            .detail("ghost", None)
            .unwrap_err()
            .starts_with("h7/plugin_unknown: ")
    );
    let none = engine
        .detail("git", Some(&Version::new(9, 0, 0)))
        .unwrap_err();
    assert!(none.starts_with("h7/plugin_unknown: "), "{none}");
}

#[test]
fn detail_of_an_update_gives_its_notes_its_diff_and_the_previous_version() {
    let mut fake = Fake::new();
    let log = "## [1.2.0]\n- Two\n\n## [1.1.0]\n- One\n\n## [1.0.0]\n- First\n";
    let none = json!({"services": {}});
    fake.add_with("git", "1.0.0", &[("README.md", "old")], none.clone(), "");
    fake.publish();
    let engine = fake.engine();
    engine.install("git", &Job::new("git")).unwrap();
    // 1.1.0 and 1.2.0 appear; the installed 1.0.0 sees the newest.
    fake.add_with(
        "git",
        "1.1.0",
        &[("CHANGELOG.md", log)],
        none.clone(),
        "- One",
    );
    fake.add_with(
        "git",
        "1.2.0",
        &[("CHANGELOG.md", log), ("README.md", "new")],
        json!({"services": {"net": {"params": {"hosts": ["x.dev"]}}}}),
        "- Two",
    );
    fake.publish();
    engine.index().unwrap();
    let d = engine.detail("git", None).unwrap();
    assert_eq!(
        (d.version.as_str(), d.installed.as_deref()),
        ("1.2.0", Some("1.0.0"))
    );
    assert_eq!(d.readme.as_deref(), Some("new"));
    assert_eq!(
        d.notes.as_deref(),
        Some("## [1.2.0]\n- Two\n\n## [1.1.0]\n- One")
    );
    let diff = d.permission_diff.unwrap();
    assert!(
        diff.iter()
            .any(|c| c.change == crate::pkg::prompt::Delta::Added && c.permission.service == "net"),
        "{diff:?}"
    );
    assert_eq!((d.previous, d.previous_diff), (None, None));
    // The installed version asked for: its folder, no registry needed.
    let mine = engine.detail("git", Some(&Version::new(1, 0, 0))).unwrap();
    assert_eq!(mine.readme.as_deref(), Some("old"));
    assert_eq!(mine.permission_diff, None);
    // Updated: the lockfile keeps the version it replaced.
    engine.update("git", &Job::new("git")).unwrap();
    assert_eq!(fake.lock().plugins["git"].other[PREVIOUS], "1.0.0");
    let d = engine.detail("git", None).unwrap();
    assert_eq!(
        (d.version.as_str(), d.installed.as_deref()),
        ("1.2.0", Some("1.2.0"))
    );
    assert_eq!(d.previous.as_deref(), Some("1.0.0"));
    assert!(d.previous_diff.is_some());
    assert_eq!(d.notes, None);
    // With no registry, Detail still reads the installed folder.
    let offline = Engine::new(
        fake.home.path(),
        Box::new(Folder(fake.dir.path().join("none"))),
        fake.keys(),
    );
    let d = offline.detail("git", None).unwrap();
    assert_eq!(
        (d.version.as_str(), d.readme.as_deref()),
        ("1.2.0", Some("new"))
    );
    assert_eq!(d.previous_diff, None);
    assert!(
        offline
            .detail("ghost", None)
            .unwrap_err()
            .starts_with("h7/unavailable: ")
    );
}
