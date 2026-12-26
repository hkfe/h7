#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_services_api::pb::approvals as a;
use h7_services_host::testing::{TestEnv, unary};
use h7_services_host::{CallCtx, Hosted};
use h7_svc_approvals::Approvals;
use prost::Message;

async fn call<R: Message + Default>(svc: &Approvals, ctx: &CallCtx, method: &str, req: impl Message) -> Result<R, String> {
    unary(svc.dispatch(ctx, method, &req.encode_to_vec())).await.map(|b| R::decode(b.as_slice()).unwrap()).map_err(|e| e.code)
}

fn add(tool: &str, decision: &str, folder: Option<&str>) -> a::AddRuleRequest {
    a::AddRuleRequest { tool: tool.into(), pattern: "*".into(), decision: decision.into(), folder: folder.map(str::to_owned) }
}

#[tokio::test(flavor = "multi_thread")]
async fn rules_are_added_folded_and_removed() {
    let env = TestEnv::new();
    let store = env.store();
    let svc = Approvals::new(store.clone());
    let ctx = env.ctx("client/tui", env.limits(h7_identity::Level::I0, &["*"], false));
    let root = env.root().to_string_lossy().into_owned();
    let sub = env.root().join("src").to_string_lossy().into_owned();
    let global: a::AddRuleReply = call(&svc, &ctx, "add_rule", add("Bash", "ask", None)).await.unwrap();
    let here: a::AddRuleReply = call(&svc, &ctx, "add_rule", add("Bash", "allow", Some(&root))).await.unwrap();
    let deeper: a::AddRuleReply = call(&svc, &ctx, "add_rule", add("Edit", "deny", Some(&sub))).await.unwrap();
    assert_eq!(global.rule.as_ref().unwrap().by, "h7://you/laptop/client/tui");
    let for_sub: a::RulesForReply = call(&svc, &ctx, "rules_for", a::RulesForRequest { folder: sub.clone() }).await.unwrap();
    let ids: Vec<String> = for_sub.rules.iter().map(|r| r.id.clone()).collect();
    assert_eq!(ids, [deeper.rule.unwrap().id, here.rule.clone().unwrap().id, global.rule.unwrap().id], "most specific folder first, global last");
    let for_root: a::RulesForReply = call(&svc, &ctx, "rules_for", a::RulesForRequest { folder: root.clone() }).await.unwrap();
    assert_eq!(for_root.rules.len(), 2);
    let removed: a::RemoveRuleReply = call(&svc, &ctx, "remove_rule", a::RemoveRuleRequest { id: here.rule.unwrap().id }).await.unwrap();
    assert!(removed.removed);
    let again: a::RemoveRuleReply = call(&svc, &ctx, "remove_rule", a::RemoveRuleRequest { id: "nope".into() }).await.unwrap();
    assert!(!again.removed);
    let all: a::ListRulesReply = call(&svc, &ctx, "list_rules", a::ListRulesRequest { folder: None }).await.unwrap();
    assert_eq!(all.rules.len(), 2);
    let fresh = Approvals::new(store);
    let all: a::ListRulesReply = call(&fresh, &ctx, "list_rules", a::ListRulesRequest { folder: None }).await.unwrap();
    assert_eq!(all.rules.len(), 2, "the log is the state");
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_rules_are_refused() {
    let env = TestEnv::new();
    let svc = Approvals::new(env.store());
    let ctx = env.i0(&["approvals:write"]);
    assert_eq!(call::<a::AddRuleReply>(&svc, &ctx, "add_rule", add("Bash", "maybe", None)).await.unwrap_err(), "h7/approvals_bad_rule");
    assert_eq!(call::<a::AddRuleReply>(&svc, &ctx, "add_rule", add("", "allow", None)).await.unwrap_err(), "h7/approvals_bad_rule");
    assert_eq!(call::<a::AddRuleReply>(&svc, &ctx, "add_rule", add("Bash", "allow", Some("relative/dir"))).await.unwrap_err(), "h7/approvals_bad_rule");
    let dotted = env.root().join("a").join("..").join("b").to_string_lossy().into_owned();
    assert_eq!(call::<a::AddRuleReply>(&svc, &ctx, "add_rule", add("Bash", "allow", Some(&dotted))).await.unwrap_err(), "h7/approvals_bad_rule", "a folder with .. parts would never match");
    let none: a::ListRulesReply = call(&svc, &ctx, "list_rules", a::ListRulesRequest { folder: None }).await.unwrap();
    assert!(none.rules.is_empty(), "a refused rule appends nothing");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_rule_twice_is_kept_once() {
    let env = TestEnv::new();
    let svc = Approvals::new(env.store());
    let ctx = env.i0(&["approvals:write"]);
    let root = env.root().to_string_lossy().into_owned();
    let first: a::AddRuleReply = call(&svc, &ctx, "add_rule", add("Bash", "allow", Some(&root))).await.unwrap();
    let second: a::AddRuleReply = call(&svc, &ctx, "add_rule", add("Bash", "allow", Some(&root))).await.unwrap();
    assert_eq!(first.rule.unwrap().id, second.rule.unwrap().id, "a repeat returns the rule already kept");
    let all: a::ListRulesReply = call(&svc, &ctx, "list_rules", a::ListRulesRequest { folder: None }).await.unwrap();
    assert_eq!(all.rules.len(), 1);
    let other: a::AddRuleReply = call(&svc, &ctx, "add_rule", add("Bash", "deny", Some(&root))).await.unwrap();
    assert!(other.rule.is_some());
    let all: a::ListRulesReply = call(&svc, &ctx, "list_rules", a::ListRulesRequest { folder: None }).await.unwrap();
    assert_eq!(all.rules.len(), 2, "a different decision is a different rule");
}

#[test]
fn applies_compares_whole_folder_parts() {
    let rule = |folder: Option<&str>| a::Rule { folder: folder.map(str::to_owned), ..a::Rule::default() };
    let base = std::env::temp_dir().join("h7-approvals-applies");
    let proj = base.join("proj");
    let p = proj.to_string_lossy().into_owned();
    assert!(h7_svc_approvals::applies(&rule(None), &proj), "a global rule applies everywhere");
    assert!(h7_svc_approvals::applies(&rule(Some(&p)), &proj));
    assert!(h7_svc_approvals::applies(&rule(Some(&p)), &proj.join("src")));
    assert!(!h7_svc_approvals::applies(&rule(Some(&p)), &base));
    assert!(!h7_svc_approvals::applies(&rule(Some(&p)), &base.join("project")), "proj is not a prefix of project");
}
