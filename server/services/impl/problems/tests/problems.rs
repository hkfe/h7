#![allow(clippy::unwrap_used, clippy::expect_used)]

//! `problems.explain` and `problems.list` (error codes spec 9.1): a core
//! code, an old name, a retired name, a plugin code and an unknown code.

use std::sync::Arc;

use h7_identity::Level;
use h7_services_api::pb::problems as p;
use h7_services_host::Hosted;
use h7_services_host::testing::{TestEnv, unary};
use h7_svc_problems::{PluginCodes, Problems};
use prost::Message;

async fn explain(svc: &Problems, code: &str) -> Result<p::CodeInfo, String> {
    let env = TestEnv::new();
    let ctx = env.ctx(
        "plugin/notes",
        env.limits(Level::I1, &["problems:read"], false),
    );
    let req = p::ExplainRequest { code: code.into() };
    match unary(svc.dispatch(&ctx, "explain", &req.encode_to_vec())).await {
        Ok(bytes) => Ok(p::ExplainReply::decode(bytes.as_slice())
            .unwrap()
            .info
            .unwrap()),
        Err(e) => Err(e.code),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_core_code_is_explained_from_the_registry() {
    let svc = Problems::new();
    let info = explain(&svc, "h7/wire_busy").await.unwrap();
    let spec = h7_errors::global()
        .get(h7_errors::codes::WIRE_BUSY)
        .unwrap();
    assert_eq!(info.code, "h7/wire_busy");
    assert_eq!(info.title, spec.title);
    assert_eq!(info.area, "wire");
    assert_eq!(info.renamed_to, None);
    assert_eq!(info.retired, None);
    // A bare name is an h7/ code.
    assert_eq!(explain(&svc, "wire_busy").await.unwrap(), info);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_old_name_answers_with_the_new_code() {
    let svc = Problems::new();
    let new = h7_errors::renamed("h7/conflict").unwrap().new;
    let info = explain(&svc, "h7/conflict").await.unwrap();
    assert_eq!(info.code, new.as_str());
    assert_eq!(info.renamed_to.as_deref(), Some(new.as_str()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_retired_name_says_when_it_went() {
    let svc = Problems::new();
    let r = h7_errors::retired("h7/agents_denied").unwrap();
    let info = explain(&svc, "h7/agents_denied").await.unwrap();
    assert_eq!(info.code, "h7/agents_denied");
    assert_eq!(info.retired.as_deref(), Some(r.release));
    assert_eq!(info.doc, r.doc);
    assert_eq!(info.next, "use h7/tool_not_granted instead");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_code_is_problems_unknown_code() {
    let svc = Problems::new();
    assert_eq!(
        explain(&svc, "h7/no_such_code_anywhere").await.unwrap_err(),
        "h7/problems_unknown_code"
    );
    assert_eq!(
        explain(&svc, "git/no_repo").await.unwrap_err(),
        "h7/problems_unknown_code"
    );
}

struct Git;

impl PluginCodes for Git {
    fn explain(&self, code: &str) -> Option<p::CodeInfo> {
        (code == "git/no_repo").then(|| p::CodeInfo {
            code: code.to_string(),
            title: "Not a git repository".into(),
            ..Default::default()
        })
    }

    fn list(&self, owner: Option<&str>) -> Vec<p::CodeInfo> {
        match owner {
            None | Some("git") => vec![self.explain("git/no_repo").unwrap()],
            Some(_) => Vec::new(),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn plugin_codes_come_from_the_plugin_layer() {
    let svc = Problems::new().with_plugins(Arc::new(Git));
    let info = explain(&svc, "git/no_repo").await.unwrap();
    assert_eq!(info.title, "Not a git repository");
    assert_eq!(
        svc.list_codes(Some("git"))
            .iter()
            .map(|c| c.code.as_str())
            .collect::<Vec<_>>(),
        ["git/no_repo"]
    );
    let core = svc.list_codes(Some("h7"));
    assert_eq!(core.len(), h7_errors::global().len());
    assert!(core.iter().all(|c| c.code.starts_with("h7/")));
    let all = svc.list_codes(None);
    assert_eq!(all.len(), core.len() + 1);
    assert!(all.windows(2).all(|w| w[0].code < w[1].code));
}
