#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};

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
}

#[test]
fn sources_name_where_they_are_and_stay_inside_their_folder() {
    assert_eq!(Web(INDEX_URL.into()).describe(), "https://h7.dev/plugins/");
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
fn update_takes_the_newest_allowed_and_keeps_explicit() {
    let mut fake = Fake::new();
    fake.add("a", "1.0.0", Tier::Community, &[]);
    fake.engine().install("a", &Job::new("a")).unwrap();
    let engine = fake.engine();
    let lines = engine.update("a", &Job::new("a")).unwrap();
    assert_eq!(lines, ["a 1.0.0 is the newest"]);
    fake.add("a", "1.1.0", Tier::Community, &[]);
    let engine = fake.engine();
    let found = engine.updates().unwrap();
    assert_eq!(
        found,
        [("a".into(), Version::new(1, 0, 0), Version::new(1, 1, 0))]
    );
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
    FAIL_SWAP.with(|f| *f.borrow_mut() = Some("app".into()));
    let job = Job::new("app");
    let err = fake.engine().install("app", &job);
    FAIL_SWAP.with(|f| *f.borrow_mut() = None);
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
