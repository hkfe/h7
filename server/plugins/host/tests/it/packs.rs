#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Team packs (plugin API v3 spec 17.7): a repo's `.h7/plugins.lock` and
//! `[approvals]` rules wait for the person, a partial answer installs only
//! what was chosen, a changed pack asks only for the change, an allow rule
//! is refused, and a rule does nothing before it is accepted.

use crate::support;

use std::collections::BTreeSet;
use std::path::Path;

use h7_kernel::Address;
use h7_kernel::budget::RestartPolicy;
use h7_plugins_host::consent::CHOICES;
use h7_plugins_host::folders::{self, Item, ItemKind, Trust};
use h7_plugins_host::packages::lockfile;
use h7_plugins_host::packs::{self, Have};
use h7_plugins_host::testing::{fake_intent_sink, fake_ui_sink};
use h7_services_api::pb::common::{Call, call::Target};
use h7_services_api::pb::intents as i;
use h7_services_api::pb::prompt::ReplyRequest;
use h7_services_api::pb::tree::PromptOpenEvent;
use prost::Message;
use serde_json::json;

const SVC: &str = "h7://you/laptop/svc/plugins";

fn sha(c: char) -> String {
    c.to_string().repeat(64)
}

fn lock_text(entries: &[(&str, &str, &str)]) -> String {
    entries
        .iter()
        .map(|(name, version, sha)| {
            format!("[plugins.{name}]\nversion = \"{version}\"\nsha256 = \"{sha}\"\n")
        })
        .collect()
}

const RULES: &str = "[approvals]\ndeny = [\"run(git push*)\", \"edit(**/.env)\"]\nask = [\"web\"]\nallow = [\"run(*)\"]\nmaybe = [\"look\"]\n";

fn nothing(_: &str) -> Have {
    Have::None
}

fn ids(items: &[Item]) -> Vec<&str> {
    items.iter().map(|i| i.id.as_str()).collect()
}

fn refused<'a>(items: &'a [Item], id: &str) -> Option<&'a str> {
    items
        .iter()
        .find(|i| i.id == id)
        .unwrap()
        .refused
        .as_deref()
}

#[test]
fn a_pack_lists_its_plugins_and_rules_and_refuses_what_it_may_not_do() {
    let lock = lock_text(&[
        ("review", "1.2.0", &sha('a')),
        ("lint", "^1", &sha('b')),
        ("Bad", "1.0.0", &sha('c')),
        ("short", "1.0.0", "abc"),
    ]);
    let text = RULES.replace("ask = [\"web\"]", "ask = [\"web\", \"Bash(rm *)\"]");
    let p = folders::parse(&text, Some(lock.as_bytes()));
    assert!(p.hash.is_some());
    let items = packs::review(&p, None, &nothing);
    assert_eq!(
        ids(&items),
        [
            "plugin:Bad",
            "plugin:lint",
            "plugin:review",
            "plugin:short",
            "deny:run(git push*)",
            "deny:edit(**/.env)",
            "ask:web",
            "ask:Bash(rm *)",
            "allow:run(*)",
            "maybe:look",
        ]
    );
    assert_eq!(refused(&items, "plugin:review"), None);
    assert!(
        refused(&items, "plugin:lint")
            .unwrap()
            .contains("not an exact version")
    );
    assert!(refused(&items, "plugin:Bad").unwrap().contains("lowercase"));
    assert!(refused(&items, "plugin:short").unwrap().contains("64 hex"));
    assert!(
        refused(&items, "allow:run(*)")
            .unwrap()
            .contains("never allow"),
        "an allow rule in a pack is refused"
    );
    assert!(
        refused(&items, "ask:Bash(rm *)")
            .unwrap()
            .contains("not a tool kind"),
        "a rule names a kind, never one backend's tool"
    );
    assert!(
        refused(&items, "maybe:look")
            .unwrap()
            .contains("not deny or ask")
    );
    assert_eq!(refused(&items, "deny:run(git push*)"), None);
    assert_eq!(refused(&items, "ask:web"), None);
    let review = items.iter().find(|i| i.id == "plugin:review").unwrap();
    assert_eq!(review.kind, ItemKind::Plugin);
    assert_eq!(review.plugin, packs::PLUGINS_GROUP);
    assert_eq!(folders::label_of(review), "install review 1.2.0");
    assert!(folders::detail_of(review).contains("trust card"));
    let rule = items
        .iter()
        .find(|i| i.id == "deny:run(git push*)")
        .unwrap();
    assert_eq!(rule.plugin, packs::RULES_GROUP);
    assert_eq!(folders::label_of(rule), "deny run(git push*)");
}

#[test]
fn an_installed_plugin_is_listed_greyed_and_a_plugin_of_your_own_is_never_replaced() {
    let lock = lock_text(&[("review", "1.2.0", &sha('a')), ("mine", "1.0.0", &sha('b'))]);
    let p = folders::parse("", Some(lock.as_bytes()));
    let have = |name: &str| match name {
        "review" => Have::Registry("1.2.0".into()),
        _ => Have::Own,
    };
    let items = packs::review(&p, None, &have);
    assert_eq!(refused(&items, "plugin:review"), Some("1.2.0 is installed"));
    let review = items.iter().find(|i| i.id == "plugin:review").unwrap();
    assert_eq!(folders::detail_of(review), "installed 1.2.0");
    assert!(
        review.in_place,
        "an installed plugin is not a problem to show"
    );
    let mine = items.iter().find(|i| i.id == "plugin:mine").unwrap();
    assert!(mine.refused.as_deref().unwrap().contains("your own"));
    assert!(!mine.in_place);
    assert!(!folders::worth_asking(&items));

    let older = |_: &str| Have::Registry("1.0.0".into());
    let items = packs::review(&p, None, &older);
    let review = items.iter().find(|i| i.id == "plugin:review").unwrap();
    assert_eq!(review.refused, None);
    assert!(folders::detail_of(review).starts_with("installed 1.0.0; moves to 1.2.0"));
}

#[test]
fn a_partial_answer_accepts_only_the_chosen() {
    let root = Path::new("/repo");
    let lock = lock_text(&[("review", "1.2.0", &sha('a')), ("lint", "2.0.0", &sha('b'))]);
    let p = folders::parse(RULES, Some(lock.as_bytes()));
    let asked = packs::review(&p, None, &nothing);
    let mut trust = Trust::default();
    let chosen = BTreeSet::from([
        "plugin:review".to_string(),
        "deny:run(git push*)".to_string(),
        "allow:run(*)".to_string(),
    ]);
    trust.record(root, &p, &asked, &chosen);
    let answered = trust.get(root).cloned();

    let plugins = packs::accepted_plugins(&p, answered.as_ref());
    assert_eq!(plugins.len(), 1);
    assert_eq!(plugins[0].name, "review");
    assert_eq!(plugins[0].version.to_string(), "1.2.0");
    assert_eq!(plugins[0].sha256, sha('a'));

    let rules = packs::accepted_rules(&p, answered.as_ref(), root);
    let got: Vec<(&str, &str, &str)> = (rules.iter())
        .map(|r| (r.decision.as_str(), r.tool.as_str(), r.pattern.as_str()))
        .collect();
    assert_eq!(
        got,
        [("deny", "run", "git push*")],
        "an allow rule is never loaded, even when sent"
    );
    assert_eq!(rules[0].folder.as_deref(), Some("/repo"));

    // The same pack asks nothing it could apply again: each part was
    // answered, and only the refused ones are listed.
    let again = packs::review(&p, answered.as_ref(), &nothing);
    assert!(!folders::worth_asking(&again));
    assert!(again.iter().all(|i| i.refused.is_some()));
}

#[test]
fn a_changed_lock_asks_again_with_only_the_change() {
    let root = Path::new("/repo");
    let first = lock_text(&[("review", "1.2.0", &sha('a')), ("lint", "2.0.0", &sha('b'))]);
    let p = folders::parse(RULES, Some(first.as_bytes()));
    let asked = packs::review(&p, None, &nothing);
    let mut trust = Trust::default();
    let all: BTreeSet<String> = asked.iter().map(|i| i.id.clone()).collect();
    trust.record(root, &p, &asked, &all);
    let answered = trust.get(root).cloned();

    let moved = lock_text(&[("review", "1.3.0", &sha('d')), ("lint", "2.0.0", &sha('b'))]);
    let changed = folders::parse(RULES, Some(moved.as_bytes()));
    assert_ne!(changed.hash, p.hash);
    let open = |items: Vec<Item>| -> Vec<Item> {
        items.into_iter().filter(|i| i.refused.is_none()).collect()
    };
    let again = open(packs::review(&changed, answered.as_ref(), &nothing));
    assert_eq!(ids(&again), ["plugin:review"], "only the change is asked");
    assert!(
        folders::detail_of(&again[0]).starts_with("the pack held 1.2.0"),
        "{}",
        folders::detail_of(&again[0])
    );
    assert!(
        packs::accepted_plugins(&changed, answered.as_ref())
            .iter()
            .all(|pp| pp.name != "review"),
        "a changed plugin waits for a new answer"
    );

    let more = RULES.replace("ask = [\"web\"]", "ask = [\"web\", \"agent\"]");
    let changed = folders::parse(&more, Some(first.as_bytes()));
    let again = open(packs::review(&changed, answered.as_ref(), &nothing));
    assert_eq!(ids(&again), ["ask:agent"]);
}

#[test]
fn a_no_at_the_install_keeps_the_plugin_declined() {
    let root = Path::new("/repo");
    let lock = lock_text(&[("review", "1.2.0", &sha('a'))]);
    let p = folders::parse("", Some(lock.as_bytes()));
    let asked = packs::review(&p, None, &nothing);
    let mut trust = Trust::default();
    trust.record(
        root,
        &p,
        &asked,
        &BTreeSet::from(["plugin:review".to_string()]),
    );
    assert_eq!(packs::accepted_plugins(&p, trust.get(root)).len(), 1);

    trust.decline(root, "plugin:review");
    assert!(packs::accepted_plugins(&p, trust.get(root)).is_empty());
    assert!(
        packs::review(&p, trust.get(root), &nothing).is_empty(),
        "a declined plugin is not asked about again while the pack holds it"
    );
    trust.decline(Path::new("/elsewhere"), "plugin:review");
    assert!(trust.get(Path::new("/elsewhere")).is_none());
}

/// A repo with `.git` and these `.h7` files.
fn repo(config: Option<&str>, lock: Option<&str>) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    std::fs::create_dir_all(dir.path().join(".h7")).unwrap();
    if let Some(text) = config {
        std::fs::write(dir.path().join(".h7").join("config.toml"), text).unwrap();
    }
    if let Some(text) = lock {
        std::fs::write(dir.path().join(".h7").join("plugins.lock"), text).unwrap();
    }
    dir
}

#[test]
fn a_lock_alone_is_a_pack() {
    let lock = lock_text(&[("review", "1.2.0", &sha('a'))]);
    let dir = repo(None, Some(&lock));
    let p = folders::read(dir.path());
    assert!(p.hash.is_some());
    assert_eq!(p.pack.plugins.len(), 1);

    let bad = repo(None, Some("[plugins\n"));
    let p = folders::read(bad.path());
    assert!(
        p.problem
            .unwrap()
            .contains("plugins.lock is not valid TOML")
    );
}

#[test]
fn a_pack_rule_does_nothing_before_acceptance() {
    let home = tempfile::tempdir().unwrap();
    let dir = repo(Some(RULES), None);
    let root = dir.path();
    let src = root.join("src");
    std::fs::create_dir_all(&src).unwrap();
    assert!(packs::rules_for(home.path(), &src).is_empty());

    let p = folders::read(root);
    assert!(packs::accepted_rules(&p, None, root).is_empty());
    let asked = packs::review(&p, None, &nothing);
    let mut trust = Trust::default();
    trust.record(root, &p, &asked, &BTreeSet::new());
    trust.save(home.path()).unwrap();
    assert!(
        packs::rules_for(home.path(), &src).is_empty(),
        "a declined rule does nothing"
    );

    let mut trust = Trust::load(home.path());
    trust.record(
        root,
        &p,
        &asked,
        &BTreeSet::from(["deny:run(git push*)".to_string()]),
    );
    trust.save(home.path()).unwrap();
    let rules = packs::rules_for(home.path(), &src);
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].tool, "run");
    assert_eq!(rules[0].decision, "deny");

    // An edit to the rules waits again; the accepted rule still holds.
    std::fs::write(
        root.join(".h7").join("config.toml"),
        RULES.replace("deny = [", "deny = [\"run(rm -rf*)\", "),
    )
    .unwrap();
    let rules = packs::rules_for(home.path(), &src);
    let tools: Vec<&str> = rules.iter().map(|r| r.pattern.as_str()).collect();
    assert_eq!(tools, ["git push*"]);
}

// The host: the pack view lists the plugins and rules, and an answer
// installs only the chosen plugin, through the install consent.

fn packs_sent(sent: &[(i::Intent, i::Target)]) -> Vec<String> {
    sent.iter()
        .filter_map(|(intent, _)| intent.view.as_ref())
        .filter(|v| v.kind == i::ViewKind::Pack as i32)
        .filter_map(|v| v.prompt.clone())
        .collect()
}

async fn reply(h: &support::Host, prompt: &str, answer: String) {
    let r = ReplyRequest {
        prompt: prompt.to_string(),
        answer: Some(answer),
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
async fn a_pack_installs_only_what_the_person_accepted() {
    let ui = fake_ui_sink();
    let home = tempfile::tempdir().unwrap();
    let h = support::start_host_ui(home, &[], RestartPolicy::plugin(), ui.clone()).await;
    let sink = fake_intent_sink();
    h.host.set_intent_sink(sink.clone());
    // `later` is in the test registry; `ghost` is not, so an install of it
    // would fail and say so.
    let lock = lock_text(&[
        ("later", "1.0.0", &h.registry.sha("later", "1.0.0")),
        ("ghost", "1.0.0", &sha('e')),
    ]);
    let dir = repo(Some(RULES), Some(&lock));
    let root = dir.path().to_path_buf();

    // Nothing installs or applies before an answer.
    h.host.open_folder(&root, None).await;
    let prompt = sink.until(|sent| packs_sent(sent).into_iter().next()).await;
    assert!(!h.home.join("plugins/later").exists());
    assert!(packs::rules_for(&h.home, &root).is_empty());
    let question = ui
        .until(|writes| {
            writes.iter().find_map(|w| match w {
                h7_plugins_host::testing::UiWrite::Set(a, props) if a.to_string() == prompt => {
                    props.iter().find_map(|(k, v)| match (*k, v) {
                        ("question", h7_statetree::Value::Str(q)) => Some(q.clone()),
                        _ => None,
                    })
                }
                _ => None,
            })
        })
        .await;
    assert!(question.contains("team pack"), "{question}");

    reply(
        &h,
        &prompt,
        json!(["plugin:later", "deny:run(git push*)"]).to_string(),
    )
    .await;

    // The install asks with its own consent, as any install does.
    let svc: Address = SVC.parse().unwrap();
    let open = support::until("the install prompt", || {
        h.store.last(&svc, "tree.prompt_open")
    })
    .await;
    let open = PromptOpenEvent::decode(open.as_slice()).unwrap();
    assert!(
        open.question.starts_with("Install later 1.0.0"),
        "{}",
        open.question
    );
    reply(
        &h,
        &format!("{SVC}/prompt/{}", open.id),
        CHOICES[0].to_string(),
    )
    .await;

    let entry = support::until("later installed", || {
        lockfile::read(&h.home).ok()?.plugins.remove("later")
    })
    .await;
    assert_eq!(entry.version, "1.0.0");
    let locked = lockfile::read(&h.home).unwrap();
    assert!(
        !locked.plugins.contains_key("ghost"),
        "a declined plugin never installs"
    );
    assert!(
        !(h.notices.0.lock().unwrap().iter()).any(|n| n.detail.contains("ghost")),
        "a declined plugin is never tried"
    );
    let rules = packs::rules_for(&h.home, &root);
    assert_eq!(rules.len(), 1, "only the accepted rule loads");
    assert_eq!(rules[0].pattern, "git push*");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pack_plugin_whose_build_differs_is_not_installed() {
    let home = tempfile::tempdir().unwrap();
    let h = support::start_host_ui(home, &[], RestartPolicy::plugin(), fake_ui_sink()).await;
    let sink = fake_intent_sink();
    h.host.set_intent_sink(sink.clone());
    let lock = lock_text(&[("later", "1.0.0", &sha('f'))]);
    let dir = repo(None, Some(&lock));
    let root = dir.path().to_path_buf();
    h.host.open_folder(&root, None).await;
    let prompt = sink.until(|sent| packs_sent(sent).into_iter().next()).await;
    reply(&h, &prompt, json!(["plugin:later"]).to_string()).await;
    let notice = support::until("the notice", || {
        (h.notices.0.lock().unwrap().iter())
            .find(|n| n.detail.contains("team pack's later was not installed"))
            .map(|n| n.detail.clone())
    })
    .await;
    assert!(notice.contains("not the"), "{notice}");
    assert!(!h.home.join("plugins/later").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_accepted_plugin_not_installed_is_tried_again_and_a_no_is_kept() {
    let home = tempfile::tempdir().unwrap();
    let h = support::start_host_ui(home, &[], RestartPolicy::plugin(), fake_ui_sink()).await;
    let sink = fake_intent_sink();
    h.host.set_intent_sink(sink.clone());
    let lock = lock_text(&[("later", "1.0.0", &h.registry.sha("later", "1.0.0"))]);
    let dir = repo(None, Some(&lock));
    let root = dir.path().to_path_buf();
    // Accepted before, but it never installed (the first try failed).
    let p = folders::read(&root);
    let asked = packs::review(&p, None, &nothing);
    let mut trust = Trust::default();
    trust.record(
        &root,
        &p,
        &asked,
        &BTreeSet::from(["plugin:later".to_string()]),
    );
    trust.save(&h.home).unwrap();

    h.host.open_folder(&root, None).await;
    let svc: Address = SVC.parse().unwrap();
    let open = support::until("the install prompt", || {
        h.store.last(&svc, "tree.prompt_open")
    })
    .await;
    let open = PromptOpenEvent::decode(open.as_slice()).unwrap();
    assert!(
        open.question.starts_with("Install later 1.0.0"),
        "{}",
        open.question
    );
    assert!(
        packs_sent(&sink.sent()).is_empty(),
        "an answered pack opens no view"
    );

    // A no at the install's own consent is kept as declined.
    reply(
        &h,
        &format!("{SVC}/prompt/{}", open.id),
        CHOICES[1].to_string(),
    )
    .await;
    support::until("the no kept", || {
        let trust = Trust::load(&h.home);
        let a = trust.get(&root)?;
        a.declined.contains_key("plugin:later").then_some(())
    })
    .await;
    assert!(!h.home.join("plugins/later").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pack_with_only_refused_parts_says_why() {
    let home = tempfile::tempdir().unwrap();
    let h = support::start_host_ui(home, &[], RestartPolicy::plugin(), fake_ui_sink()).await;
    let sink = fake_intent_sink();
    h.host.set_intent_sink(sink.clone());
    let dir = repo(Some("[approvals]\nallow = [\"run(*)\"]\n"), None);
    let root = dir.path().to_path_buf();
    h.host.open_folder(&root, None).await;
    let notice = support::until("the notice", || {
        (h.notices.0.lock().unwrap().iter())
            .find(|n| n.detail.contains("allow run(*)"))
            .map(|n| n.detail.clone())
    })
    .await;
    assert!(notice.contains("never allow"), "{notice}");
    assert!(
        packs_sent(&sink.sent()).is_empty(),
        "nothing to accept opens no view"
    );
}
