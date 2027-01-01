#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use h7_identity::Level;
use h7_kernel::Address;
use h7_services_api::pb::tools as t;
use h7_services_api::rt;
use h7_services_host::own_log::{append_event, read_all};
use h7_services_host::testing::{TestEnv, unary};
use h7_services_host::{CallCtx, Hosted};
use h7_svc_tools::{
    MAX_DESCRIPTION, MAX_OUTPUT, MAX_SCHEMA, MAX_TOOLS, MAX_WHY, REGISTERED, ToolRunner, Tools,
    fold,
};
use prost::Message;

struct Echo;
impl ToolRunner for Echo {
    fn invoke<'a>(
        &'a self,
        tool: &'a t::ToolInfo,
        input_json: &'a str,
        _: Option<&'a Address>,
        by: &'a Address,
    ) -> rt::BoxFuture<'a, Result<(String, bool), rt::ServiceError>> {
        Box::pin(async move { Ok((format!("{} ran {} for {by}", tool.owner, input_json), false)) })
    }
}

/// Answers with the thread it was given, or fails, or floods.
struct Odd;
impl ToolRunner for Odd {
    fn invoke<'a>(
        &'a self,
        tool: &'a t::ToolInfo,
        _: &'a str,
        thread: Option<&'a Address>,
        _: &'a Address,
    ) -> rt::BoxFuture<'a, Result<(String, bool), rt::ServiceError>> {
        Box::pin(async move {
            match tool.name.as_str() {
                "fails" => Err(rt::ServiceError::new(
                    "h7/plugin_crashed",
                    "the plugin stopped\n  at plugin.luau:12\n  at plugin.luau:40",
                    "",
                )),
                "rambles" => Err(rt::ServiceError::new(
                    "h7/plugin_crashed",
                    "y".repeat(10 * MAX_WHY),
                    "",
                )),
                "floods" => Ok(("x".repeat(2 * MAX_OUTPUT), true)),
                _ => Ok((thread.map(|a| a.to_string()).unwrap_or_default(), false)),
            }
        })
    }
}

async fn call<R: Message + Default>(
    svc: &Tools,
    ctx: &CallCtx,
    method: &str,
    req: impl Message,
) -> Result<R, String> {
    unary(svc.dispatch(ctx, method, &req.encode_to_vec()))
        .await
        .map(|b| R::decode(b.as_slice()).unwrap())
        .map_err(|e| e.code)
}

/// The error a call fails with, whole.
async fn call_err(svc: &Tools, ctx: &CallCtx, method: &str, req: impl Message) -> rt::ServiceError {
    unary(svc.dispatch(ctx, method, &req.encode_to_vec()))
        .await
        .unwrap_err()
}

fn reg(name: &str) -> t::RegisterRequest {
    t::RegisterRequest {
        name: name.into(),
        description: "d".into(),
        input_schema_json: r#"{"type":"object"}"#.into(),
    }
}

fn with_schema(name: &str, schema: &str) -> t::RegisterRequest {
    t::RegisterRequest {
        input_schema_json: schema.into(),
        ..reg(name)
    }
}

fn invoke(name: &str, thread: Option<&str>) -> t::InvokeRequest {
    t::InvokeRequest {
        name: name.into(),
        input_json: "{}".into(),
        thread: thread.map(Into::into),
    }
}

fn plugin(env: &TestEnv, name: &str) -> CallCtx {
    env.ctx(
        &format!("plugin/{name}"),
        env.limits(Level::I1, &["*"], false),
    )
}

async fn registered(svc: &Tools, ctx: &CallCtx, req: t::RegisterRequest) -> Result<bool, String> {
    call::<t::RegisterReply>(svc, ctx, "register", req)
        .await
        .map(|r| r.registered)
}

async fn listed(svc: &Tools, ctx: &CallCtx) -> Vec<t::ToolInfo> {
    call::<t::ListReply>(svc, ctx, "list", t::ListRequest {})
        .await
        .unwrap()
        .tools
}

#[tokio::test(flavor = "multi_thread")]
async fn register_invoke_unregister() {
    let env = TestEnv::new();
    let svc = Tools::new(env.store(), Arc::new(Echo));
    let notes = plugin(&env, "notes");
    let other = plugin(&env, "other");
    let agent = env.i1(&["tools:invoke", "tools:read"]);
    assert!(registered(&svc, &notes, reg("search_notes")).await.unwrap());
    assert!(
        !registered(&svc, &notes, reg("search_notes")).await.unwrap(),
        "the same tool again changes nothing"
    );
    assert_eq!(
        registered(&svc, &other, reg("search_notes"))
            .await
            .unwrap_err(),
        "h7/tools_taken"
    );
    assert_eq!(listed(&svc, &agent).await.len(), 1);
    let out: t::InvokeReply = call(&svc, &agent, "invoke", invoke("search_notes", None))
        .await
        .unwrap();
    assert_eq!(
        out.output,
        "h7://you/laptop/plugin/notes ran {} for h7://you/laptop/thread/t1"
    );
    assert!(!out.is_error);
    let gone = t::UnregisterRequest {
        name: "search_notes".into(),
    };
    assert!(
        !call::<t::UnregisterReply>(&svc, &other, "unregister", gone.clone())
            .await
            .unwrap()
            .removed
    );
    assert!(
        call::<t::UnregisterReply>(&svc, &notes, "unregister", gone)
            .await
            .unwrap()
            .removed
    );
    assert_eq!(
        call::<t::InvokeReply>(&svc, &agent, "invoke", invoke("search_notes", None))
            .await
            .unwrap_err(),
        "h7/tools_unknown"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_tools_are_refused() {
    let env = TestEnv::new();
    let svc = Tools::new(env.store(), Arc::new(Echo));
    let notes = plugin(&env, "notes");
    assert_eq!(
        registered(&svc, &notes, reg("Bad Name")).await.unwrap_err(),
        "h7/tools_bad_tool"
    );
    assert_eq!(
        registered(&svc, &notes, with_schema("ok", "[1]"))
            .await
            .unwrap_err(),
        "h7/tools_bad_tool"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn long_names_and_schemas_are_refused() {
    let env = TestEnv::new();
    let svc = Tools::new(env.store(), Arc::new(Echo));
    let notes = plugin(&env, "notes");
    let longest = "a".repeat(64);
    assert!(registered(&svc, &notes, reg(&longest)).await.unwrap());
    for name in [
        "a".repeat(65),
        String::new(),
        "UPPER".into(),
        "dot.ted".into(),
    ] {
        assert_eq!(
            registered(&svc, &notes, reg(&name)).await.unwrap_err(),
            "h7/tools_bad_tool",
            "{name:?}"
        );
    }
    let huge = format!(
        r#"{{"type":"object","description":"{}"}}"#,
        "x".repeat(16 * 1024)
    );
    assert_eq!(
        registered(&svc, &notes, with_schema("huge", &huge))
            .await
            .unwrap_err(),
        "h7/tools_bad_tool"
    );
    assert_eq!(listed(&svc, &notes).await.len(), 1);
    // A schema of exactly the limit is taken.
    let wrapper = r#"{"type":"object","description":""}"#;
    let exact = format!(
        r#"{{"type":"object","description":"{}"}}"#,
        "x".repeat(MAX_SCHEMA - wrapper.len())
    );
    assert_eq!(exact.len(), MAX_SCHEMA);
    assert!(
        registered(&svc, &notes, with_schema("exact", &exact))
            .await
            .unwrap()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn long_descriptions_are_refused() {
    let env = TestEnv::new();
    let svc = Tools::new(env.store(), Arc::new(Echo));
    let notes = plugin(&env, "notes");
    let longest = t::RegisterRequest {
        description: "d".repeat(MAX_DESCRIPTION),
        ..reg("longest")
    };
    assert!(registered(&svc, &notes, longest).await.unwrap());
    let over = t::RegisterRequest {
        description: "d".repeat(MAX_DESCRIPTION + 1),
        ..reg("over")
    };
    let err = call_err(&svc, &notes, "register", over).await;
    assert_eq!(err.code, "h7/tools_bad_tool");
    assert!(err.message.contains("description"), "{}", err.message);
    assert_eq!(listed(&svc, &notes).await.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn two_spellings_of_one_schema_are_one_tool() {
    let env = TestEnv::new();
    let store = env.store();
    let svc = Tools::new(store.clone(), Arc::new(Echo));
    let notes = plugin(&env, "notes");
    let spaced = "{ \"type\": \"object\",\n  \"properties\": { \"q\": { \"type\": \"string\" } } }";
    let reordered = r#"{"properties":{"q":{"type":"string"}},"type":"object"}"#;
    assert!(
        registered(&svc, &notes, with_schema("search", spaced))
            .await
            .unwrap()
    );
    assert!(
        !registered(&svc, &notes, with_schema("search", reordered))
            .await
            .unwrap(),
        "the same schema spelled another way changes nothing"
    );
    let tools = listed(&svc, &notes).await;
    assert_eq!(tools[0].input_schema_json, reordered);
    // A key given twice is stored as checked: the last one.
    let twice = r#"{"type":"object","properties":{"a":42},"properties":{}}"#;
    assert!(
        registered(&svc, &notes, with_schema("twice", twice))
            .await
            .unwrap()
    );
    let tools = listed(&svc, &notes).await;
    let stored = tools.iter().find(|t| t.name == "twice").unwrap();
    assert_eq!(
        stored.input_schema_json,
        r#"{"properties":{},"type":"object"}"#
    );
    let entries = read_all(&store, notes.service(), 1000).await.unwrap();
    assert_eq!(entries.len(), 2, "one event per tool");
}

#[tokio::test(flavor = "multi_thread")]
async fn schema_without_type_object_is_refused() {
    let env = TestEnv::new();
    let svc = Tools::new(env.store(), Arc::new(Echo));
    let notes = plugin(&env, "notes");
    for schema in ["{}", r#"{"type":"string"}"#, "not json", ""] {
        assert_eq!(
            registered(&svc, &notes, with_schema("t", schema))
                .await
                .unwrap_err(),
            "h7/tools_bad_tool",
            "{schema}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn malformed_schemas_are_refused() {
    let env = TestEnv::new();
    let svc = Tools::new(env.store(), Arc::new(Echo));
    let notes = plugin(&env, "notes");
    for schema in [
        r#"{"type":"object","anyOf":[{"required":["a"]}]}"#,
        r#"{"type":"object","properties":{"a":42}}"#,
        r##"{"type":"object","$ref":"#"}"##,
        r##"{"type":"object","properties":{"a":{"$ref":"#/$defs/nowhere"}}}"##,
    ] {
        assert_eq!(
            registered(&svc, &notes, with_schema("t", schema))
                .await
                .unwrap_err(),
            "h7/tools_bad_tool",
            "{schema}"
        );
    }
    let good = r#"{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}"#;
    assert!(
        registered(&svc, &notes, with_schema("t", good))
            .await
            .unwrap()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_has_at_most_32_tools() {
    let env = TestEnv::new();
    let svc = Tools::new(env.store(), Arc::new(Echo));
    let notes = plugin(&env, "notes");
    for i in 0..MAX_TOOLS {
        assert!(
            registered(&svc, &notes, reg(&format!("t{i}")))
                .await
                .unwrap()
        );
    }
    assert_eq!(
        registered(&svc, &notes, reg("one_more")).await.unwrap_err(),
        "h7/tools_bad_tool"
    );
    // Updating one it has is still fine, and another owner is not counted.
    let update = t::RegisterRequest {
        description: "new".into(),
        ..reg("t0")
    };
    assert!(registered(&svc, &notes, update).await.unwrap());
    assert!(
        registered(&svc, &plugin(&env, "other"), reg("one_more"))
            .await
            .unwrap()
    );
    assert_eq!(listed(&svc, &notes).await.len(), MAX_TOOLS + 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_may_update_its_tool() {
    let env = TestEnv::new();
    let svc = Tools::new(env.store(), Arc::new(Echo));
    let notes = plugin(&env, "notes");
    assert!(registered(&svc, &notes, reg("t")).await.unwrap());
    let update = t::RegisterRequest {
        description: "better".into(),
        ..reg("t")
    };
    assert!(registered(&svc, &notes, update).await.unwrap());
    let tools = listed(&svc, &notes).await;
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].description, "better");
    assert_eq!(tools[0].owner, "h7://you/laptop/plugin/notes");
}

#[tokio::test(flavor = "multi_thread")]
async fn list_is_sorted_by_name() {
    let env = TestEnv::new();
    let svc = Tools::new(env.store(), Arc::new(Echo));
    for (owner, name) in [("b", "zeta"), ("a", "alpha"), ("b", "mid")] {
        assert!(
            registered(&svc, &plugin(&env, owner), reg(name))
                .await
                .unwrap()
        );
    }
    let names: Vec<String> = listed(&svc, &plugin(&env, "a"))
        .await
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert_eq!(names, ["alpha", "mid", "zeta"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_registers_have_one_winner() {
    let env = TestEnv::new();
    let svc = Arc::new(Tools::new(env.store(), Arc::new(Echo)));
    let mut tasks = Vec::new();
    for i in 0..8 {
        let svc = svc.clone();
        let ctx = plugin(&env, &format!("p{i}"));
        tasks.push(tokio::spawn(async move {
            (
                ctx.caller().to_string(),
                registered(&svc, &ctx, reg("shared")).await,
            )
        }));
    }
    let mut winners = Vec::new();
    for task in tasks {
        match task.await.unwrap() {
            (owner, Ok(true)) => winners.push(owner),
            (_, Err(code)) => assert_eq!(code, "h7/tools_taken"),
            (owner, Ok(false)) => panic!("{owner} was told nothing changed"),
        }
    }
    assert_eq!(winners.len(), 1, "{winners:?}");
    let tools = listed(&svc, &plugin(&env, "p0")).await;
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].owner, winners[0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn fold_replays_the_log() {
    let env = TestEnv::new();
    let store = env.store();
    let svc = Tools::new(store.clone(), Arc::new(Echo));
    let notes = plugin(&env, "notes");
    let other = plugin(&env, "other");
    assert!(registered(&svc, &notes, reg("a")).await.unwrap());
    assert!(registered(&svc, &other, reg("b")).await.unwrap());
    // A conflicting registration written past the service: the first owner
    // keeps the name.
    let stolen = t::ToolRegisteredEvent {
        tool: Some(t::ToolInfo {
            name: "a".into(),
            description: "stolen".into(),
            input_schema_json: r#"{"type":"object"}"#.into(),
            owner: other.caller().to_string(),
            ..Default::default()
        }),
    };
    append_event(
        &store,
        notes.service(),
        other.caller(),
        REGISTERED,
        &stolen,
        None,
        0,
    )
    .await
    .unwrap();
    let entries = read_all(&store, notes.service(), 1000).await.unwrap();
    assert_eq!(entries.len(), 3);
    let folded: Vec<t::ToolInfo> = fold(&entries).into_values().collect();
    let listed = listed(&svc, &notes).await;
    assert_eq!(folded, listed);
    assert_eq!(listed[0].owner, "h7://you/laptop/plugin/notes");
    assert_eq!(listed[0].description, "d");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_runner_error_is_tools_failed() {
    let env = TestEnv::new();
    let svc = Tools::new(env.store(), Arc::new(Odd));
    let notes = plugin(&env, "notes");
    assert!(registered(&svc, &notes, reg("fails")).await.unwrap());
    assert!(registered(&svc, &notes, reg("rambles")).await.unwrap());
    let agent = env.i1(&["tools:invoke"]);
    let err = call_err(&svc, &agent, "invoke", invoke("fails", None)).await;
    assert_eq!(err.code, "h7/tools_failed");
    assert!(
        err.message.contains("the plugin stopped"),
        "the runner's message reaches the agent: {}",
        err.message
    );
    assert!(
        !err.message.contains("plugin.luau"),
        "only its first line: {}",
        err.message
    );
    let err = call_err(&svc, &agent, "invoke", invoke("rambles", None)).await;
    assert_eq!(err.code, "h7/tools_failed");
    assert!(
        err.message.contains(&format!("{}...", "y".repeat(MAX_WHY))),
        "{}",
        err.message
    );
    assert!(!err.message.contains(&"y".repeat(MAX_WHY + 1)));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_thread_reaches_the_runner_and_a_bad_one_is_bad_argument() {
    let env = TestEnv::new();
    let svc = Tools::new(env.store(), Arc::new(Odd));
    let notes = plugin(&env, "notes");
    assert!(registered(&svc, &notes, reg("echo")).await.unwrap());
    let agent = env.i1(&["tools:invoke"]);
    let thread = "h7://you/laptop/thread/t1";
    let out: t::InvokeReply = call(&svc, &agent, "invoke", invoke("echo", Some(thread)))
        .await
        .unwrap();
    assert_eq!(out.output, thread);
    assert_eq!(
        call::<t::InvokeReply>(
            &svc,
            &agent,
            "invoke",
            invoke("echo", Some("not an address"))
        )
        .await
        .unwrap_err(),
        "h7/bad_argument"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn long_output_is_cut_with_a_note() {
    let env = TestEnv::new();
    let svc = Tools::new(env.store(), Arc::new(Odd));
    let notes = plugin(&env, "notes");
    assert!(registered(&svc, &notes, reg("floods")).await.unwrap());
    let agent = env.i1(&["tools:invoke"]);
    let out: t::InvokeReply = call(&svc, &agent, "invoke", invoke("floods", None))
        .await
        .unwrap();
    assert!(out.is_error);
    assert!(out.output.len() <= MAX_OUTPUT);
    assert!(
        out.output.contains("[cut by H7"),
        "{}",
        &out.output[out.output.len() - 100..]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn registrations_survive_a_new_service() {
    let env = TestEnv::new();
    let store = env.store();
    let notes = plugin(&env, "notes");
    {
        let svc = Tools::new(store.clone(), Arc::new(Echo));
        assert!(registered(&svc, &notes, reg("kept")).await.unwrap());
    }
    let again = Tools::new(store, Arc::new(Echo));
    let tools = listed(&again, &notes).await;
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "kept");
    assert_eq!(
        registered(&again, &plugin(&env, "other"), reg("kept"))
            .await
            .unwrap_err(),
        "h7/tools_taken"
    );
}

/// A tool the plugin host lists for `owner`, named `<plugin>.<name>`.
fn offered(owner: &CallCtx, name: &str, description: &str) -> t::ToolInfo {
    let plugin = owner.caller().id().unwrap();
    t::ToolInfo {
        name: format!("{plugin}.{name}"),
        description: description.into(),
        input_schema_json: r#"{ "type": "object" }"#.into(),
        owner: owner.caller().to_string(),
        model_doc: Some(format!("{description}, for a model")),
        confirm: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_plugin_host_lists_each_plugins_tools_and_removes_the_rest() {
    let env = TestEnv::new();
    // One store: a second one on the same home is locked out.
    let store = env.store();
    let svc = Tools::new(Arc::clone(&store), Arc::new(Echo));
    let notes = plugin(&env, "notes");
    let git = plugin(&env, "git");
    let at = notes.service().clone();
    // A tool registered over the wire is not the host's: it stays.
    assert!(registered(&svc, &notes, reg("own")).await.unwrap());
    let first = vec![
        offered(&notes, "search", "Search notes"),
        offered(&notes, "count", "Count notes"),
        offered(&git, "status", "Git status"),
    ];
    assert!(
        svc.sync_plugins(&at, first.clone())
            .await
            .unwrap()
            .is_empty()
    );
    let names =
        |tools: Vec<t::ToolInfo>| -> Vec<String> { tools.into_iter().map(|t| t.name).collect() };
    assert_eq!(
        names(listed(&svc, &notes).await),
        ["git.status", "notes.count", "notes.search", "own"]
    );
    let search = listed(&svc, &notes)
        .await
        .into_iter()
        .find(|t| t.name == "notes.search")
        .unwrap();
    assert_eq!(
        search.input_schema_json, r#"{"type":"object"}"#,
        "canonical"
    );
    assert_eq!(
        search.model_doc.as_deref(),
        Some("Search notes, for a model")
    );
    assert_eq!(search.owner, "h7://you/laptop/plugin/notes");
    // The same listing again writes nothing.
    let before = read_all(&store, &at, 1000).await.unwrap().len();
    svc.sync_plugins(&at, first).await.unwrap();
    assert_eq!(read_all(&store, &at, 1000).await.unwrap().len(), before);
    // git was removed and notes lost a tool.
    let second = vec![offered(&notes, "search", "Search the notes")];
    assert!(svc.sync_plugins(&at, second).await.unwrap().is_empty());
    let now = listed(&svc, &notes).await;
    assert_eq!(names(now.clone()), ["notes.search", "own"]);
    assert_eq!(now[0].description, "Search the notes");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_tool_must_be_named_for_its_owner() {
    let env = TestEnv::new();
    let svc = Tools::new(env.store(), Arc::new(Echo));
    let notes = plugin(&env, "notes");
    let git = plugin(&env, "git");
    let at = notes.service().clone();
    let mut stolen = offered(&notes, "push", "Push");
    stolen.name = "git.push".into();
    let refused = svc
        .sync_plugins(&at, vec![stolen, offered(&git, "status", "Status")])
        .await
        .unwrap();
    let refused: Vec<(&str, &str)> = refused
        .iter()
        .map(|(n, e)| (n.as_str(), e.code()))
        .collect();
    assert_eq!(refused, [("git.push", "h7/tools_bad_tool")]);
    assert_eq!(
        listed(&svc, &notes)
            .await
            .into_iter()
            .map(|t| t.name)
            .collect::<Vec<_>>(),
        ["git.status"]
    );
    // Over the wire, a name with a dot is refused: only the host makes one.
    let err = call_err(&svc, &notes, "register", reg("notes.sneak")).await;
    assert_eq!(err.code, "h7/tools_bad_tool");
    assert!(
        err.message.contains("plugin.toml [tools]"),
        "{}",
        err.message
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_cannot_unregister_the_tools_the_host_lists() {
    let env = TestEnv::new();
    let svc = Tools::new(env.store(), Arc::new(Echo));
    let notes = plugin(&env, "notes");
    let at = notes.service().clone();
    svc.sync_plugins(&at, vec![offered(&notes, "search", "Search notes")])
        .await
        .unwrap();
    let gone = t::UnregisterRequest {
        name: "notes.search".into(),
    };
    assert!(
        !call::<t::UnregisterReply>(&svc, &notes, "unregister", gone)
            .await
            .unwrap()
            .removed
    );
    assert_eq!(listed(&svc, &notes).await[0].name, "notes.search");
}

#[tokio::test(flavor = "multi_thread")]
async fn input_that_is_not_a_json_object_is_bad_argument() {
    let env = TestEnv::new();
    let svc = Tools::new(env.store(), Arc::new(Echo));
    let notes = plugin(&env, "notes");
    assert!(registered(&svc, &notes, reg("search")).await.unwrap());
    let agent = env.i1(&["tools:invoke"]);
    for input in ["not json", "", "[1]", "3"] {
        let req = t::InvokeRequest {
            input_json: input.into(),
            ..invoke("search", None)
        };
        assert_eq!(
            call::<t::InvokeReply>(&svc, &agent, "invoke", req)
                .await
                .unwrap_err(),
            "h7/bad_argument",
            "{input:?}"
        );
    }
}
