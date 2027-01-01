#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Folder settings and repo trust (plugin API v3 spec 11.2 and 11.3): a
//! repo's `.h7/config.toml` `[settings]` applies only once the person
//! accepts it, a change asks only for what changed, and an edit outside
//! the gated tables asks nothing.

use crate::support;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, Instant};

use h7_kernel::budget::RestartPolicy;
use h7_plugins_host::folders::{self, Answered, Item, Trust};
use h7_plugins_host::manifest::{Kind, Setting};
use h7_plugins_host::settings::{Folder, folder_layer};
use h7_plugins_host::testing::{UiWrite, fake_intent_sink, fake_ui_sink};
use h7_services_api::pb::common::{Call, Reply, call::Target, reply};
use h7_services_api::pb::intents as i;
use h7_services_api::pb::plugin::{InvokeReply, InvokeRequest};
use h7_services_api::pb::prompt::ReplyRequest;
use h7_statetree::Value as TreeValue;
use prost::Message;
use serde_json::{Value, json};

const PLUGIN: &str = "repoprefs";
const SVC: &str = "h7://you/laptop/svc/plugins";

fn setting(key: &str, kind: Kind, default: toml::Value) -> Setting {
    Setting {
        key: key.into(),
        kind,
        default: Some(default),
        optional: false,
        title: key.into(),
        help: None,
        group: None,
        advanced: false,
        secret: false,
        reload: false,
        deprecated: None,
        renamed_from: None,
        hosts: Vec::new(),
        folder: true,
        thread: false,
        loosens: None,
    }
}

fn string(key: &str) -> Setting {
    let kind = Kind::String {
        pattern: None,
        min_len: None,
        max_len: None,
    };
    setting(key, kind, toml::Value::String("sonnet".into()))
}

fn int(key: &str) -> Setting {
    let kind = Kind::Int {
        min: None,
        max: None,
    };
    setting(key, kind, toml::Value::Integer(3))
}

/// The settings of a plugin `p`: `model`, `count`, a `loosens` one, a
/// secret, and one no folder may set.
fn declared(plugin: &str, key: &str) -> Option<Setting> {
    if plugin != "p" {
        return None;
    }
    match key {
        "model" => Some(string("model")),
        "count" => Some(int("count")),
        "allow" => Some(Setting {
            loosens: Some(true),
            folder: false,
            ..string("allow")
        }),
        "token" => Some(Setting {
            secret: true,
            ..string("token")
        }),
        "own" => Some(Setting {
            folder: false,
            ..string("own")
        }),
        _ => None,
    }
}

fn ids(items: &[Item]) -> Vec<&str> {
    items.iter().map(|i| i.id.as_str()).collect()
}

#[test]
fn the_hash_ignores_comments_whitespace_key_order_and_other_tables() {
    let a = folders::parse(
        "[settings]\n\"p/model\" = \"opus\"\n\"p/count\" = 2\n[git]\ncoauthor = false\n",
        None,
    );
    let b = folders::parse(
        "# a comment\n[git]\ncoauthor = true\n[keys]\n\"x.y\" = []\n\n[settings]\n\"p/count\"   =   2 # two\n\"p/model\" = \"opus\"\n",
        None,
    );
    assert!(a.hash.is_some());
    assert_eq!(a.hash, b.hash);
    let c = folders::parse(
        "[settings]\n\"p/model\" = \"haiku\"\n\"p/count\" = 2\n",
        None,
    );
    assert_ne!(a.hash, c.hash, "a gated value changed");
}

#[test]
fn a_nested_table_reads_as_namespaced_ids() {
    let p = folders::parse("[settings.p]\nmodel = \"opus\"\n", None);
    assert_eq!(
        p.settings.get("p/model"),
        Some(&toml::Value::String("opus".into()))
    );
}

#[test]
fn the_pack_lock_is_part_of_the_hash() {
    let text = "[settings]\n\"p/model\" = \"opus\"\n";
    let none = folders::parse(text, None);
    let one = folders::parse(text, Some(b"a = 1"));
    let two = folders::parse(text, Some(b"a = 2"));
    assert_ne!(none.hash, one.hash);
    assert_ne!(one.hash, two.hash);
}

#[test]
fn a_file_without_gated_tables_asks_nothing() {
    let p = folders::parse("[git]\ncoauthor = false\n[keys]\n\"x.y\" = []\n", None);
    assert_eq!(p.hash, None);
    assert!(folders::review(&p, None, &declared).is_empty());
}

#[test]
fn a_bad_file_proposes_nothing_and_says_why_without_its_text() {
    let p = folders::parse("[settings\n\"p/token\" = \"sk-secret\"\n", None);
    assert!(p.settings.is_empty());
    let why = p.problem.unwrap();
    assert!(why.contains("not valid TOML"), "{why}");
    assert!(!why.contains("sk-secret"), "{why}");
}

#[test]
fn refused_values_are_listed_with_their_reason() {
    let p = folders::parse(
        "[settings]\n\"p/model\" = \"opus\"\n\"p/allow\" = \"yes\"\n\"p/token\" = \"t\"\n\"p/own\" = \"x\"\n\"p/count\" = \"lots\"\n\"q/model\" = \"x\"\nbare = 1\n",
        None,
    );
    let items = folders::review(&p, None, &declared);
    let why: BTreeMap<&str, Option<&str>> = items
        .iter()
        .map(|i| (i.id.as_str(), i.refused.as_deref()))
        .collect();
    assert_eq!(why["p/model"], None);
    assert!(why["p/allow"].unwrap().contains("loosens"));
    assert!(why["p/token"].unwrap().contains("secret"));
    assert!(why["p/own"].unwrap().contains("does not let a folder"));
    assert!(why["p/count"].unwrap().starts_with("the value"));
    assert!(why["q/model"].unwrap().contains("no installed plugin"));
    assert!(why["bare"].unwrap().contains("<plugin>/<key>"));
    assert!(folders::worth_asking(&items));
    let refused: Vec<Item> = items.into_iter().filter(|i| i.refused.is_some()).collect();
    assert!(!folders::worth_asking(&refused));
    let quiet = folders::quiet_refusal(
        "p/count",
        &toml::Value::String("lots".into()),
        declared("p", "count").as_ref(),
    )
    .unwrap();
    assert!(!quiet.contains("lots"), "{quiet}");
}

#[test]
fn a_refused_value_is_asked_again_once_it_could_apply() {
    let root = Path::new("/repo");
    let p = folders::parse(
        "[settings]\n\"p/model\" = \"opus\"\n\"q/model\" = \"x\"\n",
        None,
    );
    let asked = folders::review(&p, None, &declared);
    let mut trust = Trust::default();
    let both = BTreeSet::from(["p/model".to_string(), "q/model".to_string()]);
    trust.record(root, &p, &asked, &both);
    let answered = trust.get(root).cloned();
    let a = answered.as_ref().unwrap();
    assert!(
        !a.accepted.contains_key("q/model") && !a.declined.contains_key("q/model"),
        "a refused value is not recorded"
    );

    // While q is not installed, the same file has nothing to ask.
    let again = folders::review(&p, answered.as_ref(), &declared);
    assert_eq!(ids(&again), ["q/model"]);
    assert!(!folders::worth_asking(&again));

    // Once q is installed, its value is asked, though the hash matches.
    let with_q = |plugin: &str, key: &str| {
        if plugin == "q" {
            Some(string(key))
        } else {
            declared(plugin, key)
        }
    };
    let now = folders::review(&p, answered.as_ref(), &with_q);
    assert_eq!(ids(&now), ["q/model"]);
    assert!(folders::worth_asking(&now));
}

#[test]
fn an_answer_is_recorded_and_a_change_asks_only_for_what_changed() {
    let home = tempfile::tempdir().unwrap();
    let root = Path::new("/repo");
    let first = folders::parse(
        "[settings]\n\"p/model\" = \"opus\"\n\"p/count\" = 2\n",
        None,
    );
    let asked = folders::review(&first, None, &declared);
    assert_eq!(ids(&asked), ["p/count", "p/model"]);
    let mut trust = Trust::default();
    trust.record(
        root,
        &first,
        &asked,
        &BTreeSet::from(["p/model".to_string()]),
    );
    trust.save(home.path()).unwrap();

    let trust = Trust::load(home.path());
    let answered = trust.get(root).cloned();
    assert_eq!(answered.as_ref().map(|a| a.hash.clone()), first.hash);
    assert!(
        folders::review(&first, answered.as_ref(), &declared).is_empty(),
        "the same file asks nothing"
    );
    let applied = folders::accepted_for(&first, answered.as_ref(), "p");
    assert_eq!(
        applied,
        BTreeMap::from([("model".to_string(), toml::Value::String("opus".into()))]),
        "only the accepted value applies"
    );

    let changed = folders::parse(
        "[settings]\n\"p/model\" = \"haiku\"\n\"p/count\" = 2\n",
        None,
    );
    let again = folders::review(&changed, answered.as_ref(), &declared);
    assert_eq!(
        ids(&again),
        ["p/model"],
        "the declined count is not asked again"
    );
    assert_eq!(again[0].was, Some(toml::Value::String("opus".into())));
    assert!(
        folders::accepted_for(&changed, answered.as_ref(), "p").is_empty(),
        "a changed value waits for a new answer"
    );
}

#[test]
fn the_folder_layer_sits_over_the_global_one() {
    let p = folders::parse(
        "[settings]\n\"p/model\" = \"opus\"\n\"p/count\" = \"lots\"\n",
        None,
    );
    let answered = Answered {
        hash: p.hash.clone().unwrap(),
        accepted: BTreeMap::from([
            ("p/model".to_string(), toml::Value::String("opus".into())),
            ("p/count".to_string(), toml::Value::String("lots".into())),
        ]),
        declined: BTreeMap::new(),
    };
    let folder = Folder {
        proposal: p,
        answered: Some(answered),
    };
    let settings = vec![string("model"), int("count")];
    let (layer, refused) = folder_layer("p", &settings, &folder);
    assert_eq!(layer.get("model"), Some(&json!("opus")));
    assert_eq!(layer.get("count"), None, "a bad value falls through");
    assert_eq!(refused.len(), 1);
    assert!(refused[0].contains("p/count"), "{refused:?}");
    assert!(!refused[0].contains("lots"), "the value is never repeated");
}

#[test]
fn a_repo_root_needs_git() {
    let dir = tempfile::tempdir().unwrap();
    let deep = dir.path().join("a").join("b");
    std::fs::create_dir_all(&deep).unwrap();
    assert_eq!(folders::repo_root(&deep), None);
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    assert_eq!(folders::repo_root(&deep).as_deref(), Some(dir.path()));
}

// The host: one pack view per folder, the answer applied, a change
// re-asked with only the diff, and `Settings.Changed` within a second.

/// A repo with `.git` and this `.h7/config.toml`.
fn repo(text: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    write_folder_file(dir.path(), text);
    dir
}

fn write_folder_file(root: &Path, text: &str) {
    std::fs::create_dir_all(root.join(".h7")).unwrap();
    std::fs::write(root.join(".h7").join("config.toml"), text).unwrap();
}

/// What the fixture reads in `dir`.
async fn in_folder(h: &support::Host, dir: &Path) -> Value {
    let req = InvokeRequest {
        function: "Folder".into(),
        args: json!([dir.to_string_lossy()]).to_string(),
        depth: 0,
    };
    let call = Call {
        target: Some(Target::Method("invoke".into())),
        args: req.encode_to_vec(),
    };
    let to = format!("h7://you/laptop/plugin/{PLUGIN}");
    let Reply {
        result: Some(reply::Result::Ok(ok)),
        ..
    } = support::call(&h.kernel, &to, call).await
    else {
        panic!("Folder failed");
    };
    serde_json::from_str(&InvokeReply::decode(ok.as_slice()).unwrap().result).unwrap()
}

async fn in_folder_until(
    h: &support::Host,
    dir: &Path,
    what: &str,
    want: impl Fn(&Value) -> bool,
) -> Value {
    let mut last = Value::Null;
    for _ in 0..100 {
        last = in_folder(h, dir).await;
        if want(&last) {
            return last;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {what}; the last read was {last}");
}

/// The pack intents sent so far: each one's Prompt address.
fn packs(sent: &[(i::Intent, i::Target)]) -> Vec<String> {
    sent.iter()
        .filter_map(|(intent, _)| intent.view.as_ref())
        .filter(|v| v.kind == i::ViewKind::Pack as i32)
        .filter_map(|v| v.prompt.clone())
        .collect()
}

/// The `choices` and the `choices_detail` ids of the Prompt at `addr`, as
/// last written.
fn prompt_of(writes: &[UiWrite], addr: &str) -> Option<(Vec<String>, Vec<i::AskChoice>)> {
    writes.iter().rev().find_map(|w| match w {
        UiWrite::Set(a, props) if a.to_string() == addr => {
            let mut choices = None;
            let mut detail = None;
            for (k, v) in props {
                match (*k, v) {
                    ("choices", TreeValue::List(items)) => {
                        choices = Some(
                            items
                                .iter()
                                .filter_map(|x| x.as_str().map(String::from))
                                .collect(),
                        );
                    }
                    ("choices_detail", TreeValue::List(items)) => {
                        detail = Some(
                            items
                                .iter()
                                .filter_map(|x| match x {
                                    TreeValue::Bytes(b) => i::AskChoice::decode(b.as_ref()).ok(),
                                    _ => None,
                                })
                                .collect(),
                        );
                    }
                    _ => {}
                }
            }
            Some((choices?, detail?))
        }
        _ => None,
    })
}

async fn answer(h: &support::Host, prompt: &str, accepted: &[&str]) {
    let r = ReplyRequest {
        prompt: prompt.to_string(),
        answer: Some(json!(accepted).to_string()),
        by: Some("h7://you/laptop/client/tui".into()),
        timed_out: false,
    };
    let call = Call {
        target: Some(Target::Method("reply".into())),
        args: r.encode_to_vec(),
    };
    support::call(&h.kernel, SVC, call).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_applies_only_what_the_person_accepted() {
    let ui = fake_ui_sink();
    let home = tempfile::tempdir().unwrap();
    let h = support::start_host_ui(home, &[PLUGIN], RestartPolicy::plugin(), ui.clone()).await;
    let sink = fake_intent_sink();
    h.host.set_intent_sink(sink.clone());
    let repo = repo(
        "[settings]\n\"repoprefs/model\" = \"opus\"\n\"repoprefs/allow_all\" = true\n\"repoprefs/count\" = \"lots\"\n[git]\ncoauthor = false\n",
    );
    let root = repo.path().to_path_buf();

    // Before an answer, the folder changes nothing.
    let before = in_folder(&h, &root).await;
    assert_eq!(before["model"], json!("sonnet"));

    h.host.open_folder(&root.join("src"), None).await;
    let prompt = sink.until(|sent| packs(sent).into_iter().next()).await;
    let (choices, detail) = prompt_of(&ui.writes(), &prompt).unwrap();
    assert_eq!(
        choices,
        ["repoprefs/model"],
        "only a value that can apply is a choice"
    );
    let listed: Vec<&str> = detail.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(
        listed,
        ["repoprefs/allow_all", "repoprefs/count", "repoprefs/model"],
        "a refused value is still listed"
    );
    let greyed = detail
        .iter()
        .find(|c| c.id == "repoprefs/allow_all")
        .unwrap();
    assert!(greyed.detail.as_deref().unwrap().contains("loosens"));
    assert_eq!(greyed.group.as_deref(), Some(PLUGIN));

    // A second thread in the folder does not ask twice while it waits.
    h.host.open_folder(&root, None).await;
    assert_eq!(packs(&sink.sent()).len(), 1);

    answer(&h, &prompt, &["repoprefs/model", "repoprefs/allow_all"]).await;
    let s = in_folder_until(&h, &root, "the accepted model", |s| s["model"] == "opus").await;
    assert_eq!(
        s["allow_all"],
        json!(false),
        "a loosens value never applies"
    );
    assert_eq!(s["count"], json!(3), "a bad value keeps the value below");
    assert!(h.home.join(folders::TRUST_FILE).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_gated_change_asks_again_with_only_the_change() {
    let ui = fake_ui_sink();
    let home = tempfile::tempdir().unwrap();
    let h = support::start_host_ui(home, &[PLUGIN], RestartPolicy::plugin(), ui.clone()).await;
    let sink = fake_intent_sink();
    h.host.set_intent_sink(sink.clone());
    let text = "[settings]\n\"repoprefs/model\" = \"opus\"\n\"repoprefs/count\" = 5\n";
    let repo = repo(text);
    let root = repo.path().to_path_buf();
    h.host.open_folder(&root, None).await;
    let prompt = sink.until(|sent| packs(sent).into_iter().next()).await;
    answer(&h, &prompt, &["repoprefs/model", "repoprefs/count"]).await;
    in_folder_until(&h, &root, "the accepted values", |s| {
        s["model"] == "opus" && s["count"] == 5
    })
    .await;

    // A comment and a [git] edit ask nothing.
    write_folder_file(
        &root,
        &format!("# team settings\n{text}\n[git]\ncoauthor = false\n"),
    );
    tokio::time::sleep(folders::POLL * 4).await;
    assert_eq!(packs(&sink.sent()).len(), 1, "no new pack view");

    // A gated change: the value falls back within a second and asks again.
    let edited = Instant::now();
    write_folder_file(
        &root,
        "[settings]\n\"repoprefs/model\" = \"haiku\"\n\"repoprefs/count\" = 5\n",
    );
    // Settings.Changed fires on a later turn of the plugin than the one
    // that sets the value, so wait for both.
    let s = in_folder_until(&h, &root, "the fall back", |s| {
        s["model"] == "sonnet"
            && (s["changed"].as_str()).is_some_and(|c| c.contains("model@folder;"))
    })
    .await;
    // The watcher looks every POLL, well inside the spec's second.
    assert!(
        edited.elapsed() < Duration::from_secs(1),
        "{:?}",
        edited.elapsed()
    );
    assert!(
        s["changed"].as_str().unwrap().contains("model@folder;"),
        "{s}"
    );
    assert_eq!(s["count"], json!(5), "an unchanged accepted value stays");
    let again = sink.until(|sent| packs(sent).into_iter().nth(1)).await;
    let (choices, detail) = prompt_of(&ui.writes(), &again).unwrap();
    assert_eq!(choices, ["repoprefs/model"], "only the change is asked");
    assert_eq!(detail.len(), 1);
    assert!(
        detail[0]
            .detail
            .as_deref()
            .unwrap()
            .contains("was \"opus\"")
    );
}

/// The `h7/plugin_setting_invalid` notices raised so far: each one's text.
fn setting_notices(h: &support::Host) -> Vec<String> {
    (h.notices.0.lock().unwrap().iter())
        .filter(|n| n.code == "h7/plugin_setting_invalid")
        .map(|n| n.detail.clone())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_value_falls_through_and_notifies() {
    let home = tempfile::tempdir().unwrap();
    let h = support::start_host_ui(home, &[PLUGIN], RestartPolicy::plugin(), fake_ui_sink()).await;
    let repo = repo("[settings]\n\"repoprefs/count\" = \"lots\"\n");
    let root = repo.path().to_path_buf();
    // The person accepted the value before (an older plugin took text).
    let p = folders::read(&root);
    let key = root.to_string_lossy().replace('\\', "/");
    let trust = Trust {
        folders: BTreeMap::from([(
            key,
            Answered {
                hash: p.hash.clone().unwrap(),
                accepted: BTreeMap::from([(
                    "repoprefs/count".to_string(),
                    toml::Value::String("lots".into()),
                )]),
                declined: BTreeMap::new(),
            },
        )]),
    };
    trust.save(&h.home).unwrap();

    // The first read keeps the value below and tells the person once.
    let s = in_folder(&h, &root).await;
    assert_eq!(s["count"], json!(3));
    let shown = support::until("the notice", || {
        Some(setting_notices(&h)).filter(|n| !n.is_empty())
    })
    .await;
    assert!(shown[0].contains("repoprefs/count"), "{shown:?}");
    assert!(!shown[0].contains("lots"), "the value is never repeated");
    in_folder(&h, &root).await;
    assert_eq!(setting_notices(&h).len(), 1, "shown once");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_with_only_refused_values_notifies_and_asks_nothing() {
    let home = tempfile::tempdir().unwrap();
    let h = support::start_host_ui(home, &[PLUGIN], RestartPolicy::plugin(), fake_ui_sink()).await;
    let sink = fake_intent_sink();
    h.host.set_intent_sink(sink.clone());
    let repo = repo("[settings]\n\"repoprefs/count\" = \"lots\"\n\"absent/model\" = \"x\"\n");
    let root = repo.path().to_path_buf();
    h.host.open_folder(&root, None).await;
    let shown = support::until("the notice", || {
        Some(setting_notices(&h)).filter(|n| !n.is_empty())
    })
    .await;
    assert_eq!(
        shown.len(),
        1,
        "a plugin not installed is no problem: {shown:?}"
    );
    assert!(shown[0].contains("repoprefs/count"), "{shown:?}");
    assert!(!shown[0].contains("lots"), "the value is never repeated");
    assert!(
        packs(&sink.sent()).is_empty(),
        "nothing to accept, no pack view"
    );
}

// The manifest: `folder`, `thread` and `loosens` (spec 11.1).

const HEAD: &str = "schema = 4\nname = \"demo\"\nversion = \"0.1.0\"\ndescription = \"d\"\n";

#[test]
fn a_setting_says_which_layers_may_set_it() {
    let m = h7_plugins_host::manifest::parse(
        &format!(
            "{HEAD}[settings.model]\ntype = \"string\"\ndefault = \"haiku\"\nfolder = true\nthread = true\n[settings.allow]\ntype = \"bool\"\ndefault = false\nloosens = true\n"
        ),
        "plugin.toml",
    )
    .unwrap();
    let model = m.settings.iter().find(|s| s.key == "model").unwrap();
    assert!(model.folder && model.thread);
    assert_eq!(model.loosens, None);
    assert_eq!(model.folder_refuses(), None);
    let allow = m.settings.iter().find(|s| s.key == "allow").unwrap();
    assert_eq!(allow.loosens, Some(true));
    assert!(allow.folder_refuses().is_some());
}

#[test]
fn a_loosens_setting_cannot_be_a_folder_one() {
    let problems = h7_plugins_host::manifest::parse(
        &format!(
            "{HEAD}[settings.allow]\ntype = \"bool\"\ndefault = false\nfolder = true\nloosens = true\n"
        ),
        "plugin.toml",
    )
    .unwrap_err();
    assert!(
        problems
            .iter()
            .any(|p| p.key == ["settings", "allow", "folder"] && p.message.contains("loosens")),
        "{problems:?}"
    );
}

/// The check's problems with code `h7/check_lint` for a plugin whose
/// settings are `settings`.
fn lints(settings: &str) -> Vec<h7_plugins_host::manifest::Problem> {
    let dir = tempfile::tempdir().unwrap();
    let plugin = dir.path().join("demo");
    std::fs::create_dir_all(plugin.join("src")).unwrap();
    std::fs::write(plugin.join("plugin.toml"), format!("{HEAD}{settings}")).unwrap();
    std::fs::write(plugin.join("src").join("init.luau"), "--!strict\n").unwrap();
    h7_plugins_host::manifest::check_dir(&plugin)
        .into_iter()
        .filter(|p| {
            p.code.as_str() == "h7/check_lint" && p.key.last().is_some_and(|k| k == "loosens")
        })
        .collect()
}

#[test]
fn the_check_asks_for_loosens_on_an_allow_skip_or_bypass_setting() {
    let warned = lints("[settings.allow_all]\ntype = \"bool\"\ndefault = false\n");
    assert_eq!(warned.len(), 1, "{warned:?}");
    assert_eq!(warned[0].level, h7_plugins_host::manifest::Severity::Warn);
    let by_help = lints(
        "[settings.fast]\ntype = \"bool\"\ndefault = false\nhelp = \"Skips the review step\"\n",
    );
    assert_eq!(by_help.len(), 1, "{by_help:?}");
    assert!(
        lints("[settings.allow_all]\ntype = \"bool\"\ndefault = false\nloosens = false\n")
            .is_empty(),
        "loosens = false silences it"
    );
    assert!(lints("[settings.model]\ntype = \"string\"\ndefault = \"x\"\n").is_empty());
}
