//! Schema 3 rules that the fixtures cannot show: limits at their edge,
//! what a problem says, and what the registry index takes.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_plugins_host::manifest::{Manifest, index_entry, parse, to_json};

const HEAD: &str = "schema = 3\nname = \"demo\"\nversion = \"0.1.0\"\ndescription = \"d\"\n";

fn read(extra: &str) -> Result<Manifest, Vec<h7_plugins_host::manifest::Problem>> {
    parse(&format!("{HEAD}{extra}"), "plugin.toml")
}

/// The message of the problem at `key`.
fn said(extra: &str, key: &[&str]) -> String {
    let problems = read(extra).unwrap_err();
    problems
        .iter()
        .find(|p| p.key == key)
        .unwrap_or_else(|| panic!("no problem at {key:?}: {problems:?}"))
        .message
        .clone()
}

fn tools(n: usize) -> String {
    let mut text = String::from("[services]\ntools = \"^2.0\"\n");
    for i in 0..n {
        text.push_str(&format!("[tools.t{i}]\ndescription = \"d\"\n"));
    }
    text
}

#[test]
fn a_plugin_gives_at_most_32_tools() {
    assert_eq!(read(&tools(32)).unwrap().tools.len(), 32);
    assert!(said(&tools(33), &["tools"]).contains("at most 32 tools"));
}

#[test]
fn a_tool_name_fits_in_64_characters_with_its_prefix() {
    // mcp__h7__ + 14 + _ + 40 is 64.
    let fits = format!(
        "[services]\ntools = \"^2.0\"\n[tools.{}]\ndescription = \"d\"\n",
        "t".repeat(40)
    );
    let name = "x".repeat(14);
    let text =
        format!("schema = 3\nname = \"{name}\"\nversion = \"0.1.0\"\ndescription = \"d\"\n{fits}");
    assert!(parse(&text, "plugin.toml").is_ok());
    let over = text.replace(&name, &"x".repeat(15));
    let problems = parse(&over, "plugin.toml").unwrap_err();
    assert!(
        problems
            .iter()
            .any(|p| p.message.contains("the limit is 64")),
        "{problems:?}"
    );
}

#[test]
fn memory_has_a_floor_and_a_ceiling() {
    assert!(said("[load]\nmemory = 1\n", &["load", "memory"]).contains("from 4 to 256 MiB"));
    assert_eq!(
        read("[load]\nmemory = \"4MB\"\n").unwrap().load.memory,
        4 << 20
    );
}

#[test]
fn limits_take_their_exact_edge() {
    assert_eq!(
        read("[load]\nmemory = \"256MB\"\n").unwrap().load.memory,
        256 << 20
    );
    let tool = "[services]\ntools = \"^2.0\"\n[tools.t]\ndescription = \"d\"\n";
    let m = read(&format!("{tool}timeout_ms = 600000\n")).unwrap();
    assert_eq!(m.tools["t"].timeout_ms, 600_000);
    assert!(
        said(
            &format!("{tool}timeout_ms = 600001\n"),
            &["tools", "t", "timeout_ms"]
        )
        .contains("600000")
    );
    // 200 characters, not bytes: each is two bytes in UTF-8.
    let why = "é".repeat(200);
    let m = read(&format!(
        "[services]\nui = {{ version = \"^2.0\", why = \"{why}\" }}\n"
    ))
    .unwrap();
    assert_eq!(m.services["ui"].why.as_deref(), Some(why.as_str()));
    let over = format!("[services]\nui = {{ version = \"^2.0\", why = \"{why}é\" }}\n");
    assert!(said(&over, &["services", "ui", "why"]).contains("at most 200"));
}

#[test]
fn schema_2_keys_name_what_replaced_them() {
    assert!(said("[h7]\napi = \"^2\"\n", &["h7", "api"]).contains("[services]"));
    assert!(said("[load]\nlazy = true\n", &["load", "lazy"]).contains("eager = true"));
    assert!(said("[storage]\nfiles = true\n", &["storage", "files"]).contains("fs = "));
}

#[test]
fn an_empty_required_parameter_says_it_is_needed() {
    let text = "[services]\nexec = { version = \"^2.0\", programs = [] }\n";
    let message = said(text, &["services", "exec", "programs"]);
    assert!(message.contains("Exec needs at least one"), "{message}");
    assert!(!message.contains("leave it out"), "{message}");
    let optional = "[services]\nfs = { version = \"^2.0\", read = [] }\n";
    assert!(said(optional, &["services", "fs", "read"]).contains("leave it out"));
}

#[test]
fn events_and_row_kinds_are_listed() {
    let on = &["load", "on", "0"];
    // Events come from the schema (registry::EVENTS): 0.5's Sessions
    // signals are gone.
    assert!(said("[load]\non = [\"event:plugins.nope\"]\n", on).contains("started"));
    assert!(
        said("[load]\non = [\"event:Sessions.TurnEnded\"]\n", on)
            .contains("not a service with events")
    );
    // A 0.6 schema event is a trigger too (the plugin host subscribes).
    assert!(read("[load]\non = [\"event:plugins.started\"]\n").is_ok());
    assert!(read("[load]\non = [\"event:Plugins.Started\"]\n").is_ok());
    assert!(read("[load]\non = [\"event:plugins.nope\"]\n").is_err());
    assert!(said("[load]\non = [\"row:asistant\"]\n", on).contains("assistant"));
}

#[test]
fn a_row_trigger_takes_a_tool_kind_only_on_tool_rows() {
    let on = &["load", "on", "0"];
    assert!(said("[load]\non = [\"row:tool:agnet\"]\n", on).contains("edit"));
    assert!(said("[load]\non = [\"row:user:agent\"]\n", on).contains("only a tool row"));
    assert!(read("[load]\non = [\"row:tool:mcp\"]\n").is_ok());
}

#[test]
fn x_keys_under_services_grant_nothing() {
    let m = read("[services]\nx-note = \"mine\"\nx-fs = { version = \"^2.0\" }\n").unwrap();
    assert!(m.services.is_empty(), "{:?}", m.services);
}

#[test]
fn x_keys_under_tools_and_stores_declare_nothing() {
    let mut text = tools(32);
    text.push_str("[tools.x-note]\nmine = 1\n");
    text.push_str("[storage.stores.x-note]\nmine = 1\n[storage.stores.cache]\nscope = \"global\"\nversion = 1\nschema = \"any\"\n");
    let m = read(&text).unwrap();
    assert_eq!(m.tools.len(), 32);
    assert!(!m.tools.contains_key("x-note"));
    assert_eq!(
        m.storage.unwrap().stores.keys().collect::<Vec<_>>(),
        ["cache"]
    );
}

#[test]
fn fs_paths_refuse_device_names_with_superscript_digits() {
    // Windows drops spaces before the extension: `NUL .txt` is NUL.
    for name in [
        "COM\u{b9}.txt",
        "lpt\u{b2}",
        "com\u{b3}",
        "NUL .txt",
        "COM1 .dat",
    ] {
        for key in ["read", "write"] {
            let text =
                format!("[services]\nfs = {{ version = \"^2.0\", {key} = [\"$data/{name}\"] }}\n");
            assert!(read(&text).is_err(), "{key} {name}");
        }
    }
    let fine = "[services]\nfs = { version = \"^2.0\", read = [\"$data/com\u{b9}x\"] }\n";
    assert!(read(fine).is_ok());
}

#[test]
fn check_dir_skips_the_v1_lazy_scan_for_schema_3() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("demo");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugin.toml"), HEAD).unwrap();
    std::fs::write(dir.join("init.luau"), "h7.theme({})\n").unwrap();
    let problems = h7_plugins_host::manifest::check_dir(&dir);
    assert!(
        !problems.iter().any(|p| p.message.contains("lazy plugin")),
        "{problems:?}"
    );
}

#[test]
fn windows_device_names_are_refused() {
    for name in ["con", "nul", "com1", "lpt9", "aux"] {
        let text = HEAD.replace("\"demo\"", &format!("\"{name}\""));
        let problems = parse(&text, "plugin.toml").unwrap_err();
        assert!(
            problems
                .iter()
                .any(|p| p.message.contains("Windows device name")),
            "{name}: {problems:?}"
        );
    }
    let fine = HEAD.replace("\"demo\"", "\"console\"");
    assert!(parse(&fine, "plugin.toml").is_ok());
    assert!(h7_plugins_host::manifest::valid_name("com10"));
    assert!(!h7_plugins_host::manifest::valid_name("com1"));
}

#[test]
fn the_registry_index_takes_schemas_1_and_2_only() {
    let m = read("").unwrap();
    assert!(index_entry(&m).unwrap_err().contains("schema 3"));
    let two = "schema = 2\nname = \"demo\"\nversion = \"0.1.0\"\ndescription = \"d\"\n[h7]\napi = \"^1\"\n";
    assert!(index_entry(&parse(two, "plugin.toml").unwrap()).is_ok());
}

#[test]
fn a_plugin_name_cannot_start_with_x() {
    // `x-` keys in [dependencies] and [conflicts] are free and declare
    // nothing, so a provider named x-groups could never be depended on.
    let provider = HEAD.replace("\"demo\"", "\"x-groups\"");
    let problems = parse(&provider, "plugin.toml").unwrap_err();
    assert!(
        problems
            .iter()
            .any(|p| p.key == ["name"] && p.message.contains("cannot start with x-")),
        "{problems:?}"
    );
    let consumer =
        read("[dependencies]\nx-groups = \"^1\"\n[conflicts]\nx-other = \"*\"\n").unwrap();
    assert!(consumer.dependencies.is_empty());
    assert!(consumer.conflicts.is_empty());
}

#[test]
fn a_reserved_default_key_or_mode_is_a_warning() {
    let keys = "[keys.a]\nkeys = [\"ctrl+c\", \"ctrl+b\"]\ndescription = \"a\"\n\
                [keys.b]\nkeys = \"j\"\ndescription = \"b\"\nmode = \"transcript\"\n\
                [keys.c]\nkeys = [\"j\", \"enter\"]\ndescription = \"c\"\nmode = \"surface\"\n\
                [keys.d]\nkeys = [\"<leader>g\", \"Escape\"]\ndescription = \"d\"\n";
    let m = read(keys).unwrap();
    let got: Vec<(String, String)> = (m.warnings.iter())
        .map(|p| (p.code.as_str().to_string(), p.key.join(".")))
        .collect();
    let want = [
        ("h7/check_key_reserved", "keys.a.keys"),
        ("h7/check_mode_reserved", "keys.b.mode"),
        ("h7/check_key_reserved", "keys.b.keys"),
        ("h7/check_key_reserved", "keys.d.keys"),
    ];
    let want: Vec<(String, String)> = (want.iter())
        .map(|(c, k)| (c.to_string(), k.to_string()))
        .collect();
    assert_eq!(got, want);
    assert!(m.warnings.iter().all(|p| p.level.as_str() == "warn"));
}

/// H7 serves plugin tools to the agent over MCP, so a manifest may
/// declare them with the Tools service (0.5.0 refused both).
#[test]
fn tools_are_read_with_the_tools_service() {
    let text = format!(
        "{}[tools.t]\ndescription = \"d\"\nread_only = true\n",
        tools(0)
    );
    let m = read(&text).unwrap();
    assert_eq!(m.tools["t"].description, "d");
    assert!(m.tools["t"].read_only);
    // A table of x- keys declares nothing.
    assert!(read("[tools.x-note]\nmine = 1\n").is_ok());
}

fn tool_with(input: &str) -> String {
    format!("{}[tools.t]\ndescription = \"d\"\n{input}", tools(0))
}

#[test]
fn a_tool_input_is_an_inline_json_schema() {
    // With none, the tool takes no arguments.
    let m = read(&tool_with("")).unwrap();
    assert_eq!(m.tools["t"].input, serde_json::json!({"type": "object"}));
    // The example in apis/tools/examples/required-args.luau.
    let input = "input = { type = \"object\", properties = { path = { type = \"string\", description = \"Relative to the notes folder\" } }, required = [\"path\"] }\n";
    let m = read(&tool_with(input)).unwrap();
    let want = serde_json::json!({
        "type": "object",
        "properties": {"path": {"type": "string", "description": "Relative to the notes folder"}},
        "required": ["path"],
    });
    assert_eq!(m.tools["t"].input, want);
    // The index carries it, so tools/list can send it before the plugin loads.
    assert_eq!(to_json(&m)["tools"]["t"]["input"], want);
    let nested = "input = { type = \"object\", properties = { tags = { type = \"array\", items = { type = \"string\", enum = [\"a\", \"b\"] } }, n = { type = [\"integer\", \"null\"], default = 1 } } }\n";
    assert!(read(&tool_with(nested)).is_ok());
}

#[test]
fn a_tool_has_a_model_doc_and_a_confirm_text() {
    let input = "model_doc = \"Finds notes that hold the words.\"\n\
                 confirm = \"Search notes for {query}\"\n\
                 input = { type = \"object\", properties = { query = { type = \"string\" } } }\n";
    let m = read(&tool_with(input)).unwrap();
    let t = &m.tools["t"];
    assert_eq!(
        t.model_doc.as_deref(),
        Some("Finds notes that hold the words.")
    );
    assert_eq!(t.confirm.as_deref(), Some("Search notes for {query}"));
    assert_eq!(
        to_json(&m)["tools"]["t"]["confirm"],
        "Search notes for {query}"
    );
    // Neither is required.
    let m = read(&tool_with("")).unwrap();
    assert_eq!(
        (
            m.tools["t"].model_doc.as_ref(),
            m.tools["t"].confirm.as_ref()
        ),
        (None, None)
    );
}

#[test]
fn a_confirm_hole_names_a_field_of_the_input() {
    let at = &["tools", "t", "confirm"];
    let said = |rest: &str| {
        let problems = read(&tool_with(rest)).unwrap_err();
        problems
            .iter()
            .find(|p| p.key == at)
            .unwrap_or_else(|| panic!("no problem at {at:?}: {problems:?}"))
            .message
            .clone()
    };
    let e = said("confirm = \"Delete {path}\"\n");
    assert!(e.contains("{path} names no field"), "{e}");
    let e = said(
        "confirm = \"Delete {path\"\ninput = { type = \"object\", properties = { path = { type = \"string\" } } }\n",
    );
    assert!(e.contains("with no }"), "{e}");
    let e = said(&format!("confirm = \"{}\"\n", "x".repeat(201)));
    assert!(e.contains("at most 200 bytes"), "{e}");
    let e = read(&tool_with(&format!(
        "model_doc = \"{}\"\n",
        "x".repeat(4097)
    )))
    .unwrap_err();
    assert!(
        e.iter().any(|p| p.key == ["tools", "t", "model_doc"]),
        "{e:?}"
    );
}

#[test]
fn a_bad_tool_input_says_what_is_wrong() {
    let at = &["tools", "t", "input"];
    let said_tools = |input: &str| {
        let problems = read(&tool_with(input)).unwrap_err();
        problems
            .iter()
            .find(|p| p.key == at)
            .unwrap_or_else(|| panic!("no problem at {at:?}: {problems:?}"))
            .message
            .clone()
    };
    assert!(said_tools("input = \"object\"\n").contains("inline table"));
    assert!(said_tools("input = { type = \"string\" }\n").contains("type = \"object\""));
    assert!(said_tools("input = { properties = {} }\n").contains("type = \"object\""));
    let e = said_tools("input = { type = \"object\", properties = { p = { type = \"text\" } } }\n");
    assert!(e.contains("input.properties.p.type must be one of"), "{e}");
    let e = said_tools("input = { type = \"object\", required = [\"a\", \"a\"] }\n");
    assert!(
        e.contains("input.required must be a list of distinct names"),
        "{e}"
    );
    let e = said_tools("input = { type = \"object\", oneOf = [] }\n");
    assert!(e.contains("input.oneOf is not a keyword H7 takes"), "{e}");
    assert!(e.contains("type, properties, required"), "{e}");
    let e = said_tools("input = { type = \"object\", properties = { p = 1 } }\n");
    assert!(e.contains("input.properties.p is not a schema"), "{e}");
}

#[test]
fn a_tool_input_is_at_most_16_kib() {
    // Each property is `"pNNNN":{"type":"string"}`, 25 bytes as JSON.
    let input = |n: usize| {
        let props: Vec<String> = (0..n)
            .map(|i| format!("p{i:04} = {{ type = \"string\" }}"))
            .collect();
        format!(
            "input = {{ type = \"object\", properties = {{ {} }} }}\n",
            props.join(", ")
        )
    };
    let size = |n: usize| {
        let props: serde_json::Map<String, serde_json::Value> = (0..n)
            .map(|i| (format!("p{i:04}"), serde_json::json!({"type": "string"})))
            .collect();
        serde_json::to_string(&serde_json::json!({"type": "object", "properties": props}))
            .unwrap()
            .len()
    };
    let fits = (1..2000)
        .take_while(|&n| size(n) <= 16 * 1024)
        .last()
        .unwrap();
    let m = read(&tool_with(&input(fits))).unwrap();
    assert_eq!(
        serde_json::to_string(&m.tools["t"].input).unwrap().len(),
        size(fits)
    );
    let problems = read(&tool_with(&input(fits + 1))).unwrap_err();
    assert!(
        problems
            .iter()
            .any(|p| p.key == ["tools", "t", "input"] && p.message.contains("at most 16 KiB")),
        "{problems:?}"
    );
}

#[test]
fn a_command_may_declare_its_usage_and_that_it_needs_a_thread() {
    let m = read(
        "[commands.wt]\ndescription = \"Worktrees\"\nusage = \"/wt new <name>\"\nneeds_thread = true\n\
         [commands.plain]\ndescription = \"Plain\"\n",
    )
    .unwrap();
    let wt = &m.commands["wt"];
    assert_eq!(
        (wt.usage.as_deref(), wt.needs_thread),
        (Some("/wt new <name>"), Some(true))
    );
    let plain = &m.commands["plain"];
    assert_eq!((plain.usage.as_deref(), plain.needs_thread), (None, None));
    assert_eq!(to_json(&m)["commands"]["wt"]["usage"], "/wt new <name>");
    assert_eq!(to_json(&m)["commands"]["wt"]["needs_thread"], true);
    assert!(to_json(&m)["commands"]["plain"].get("usage").is_none());
}

#[test]
fn a_command_declares_its_args_aliases_category_and_hidden() {
    let m = read(
        "[commands.review]\ndescription = \"Review\"\ncategory = \"git\"\naliases = [\"rv\"]\nhidden = false\n\
         [commands.review.args.target]\nkind = \"choice\"\nrequired = true\ncomplete = true\ndoc = \"A branch\"\n\
         [commands.review.args.base]\nkind = \"thread\"\n\
         [commands.review.args.note]\n",
    )
    .unwrap();
    let r = &m.commands["review"];
    assert_eq!(
        (r.category.as_deref(), r.aliases.as_slice(), r.hidden),
        (Some("git"), &["rv".to_owned()][..], Some(false))
    );
    // In file order; kind is text when unset.
    let args: Vec<(&str, &str, bool, bool, Option<&str>)> = r
        .args
        .iter()
        .map(|a| {
            (
                a.name.as_str(),
                a.kind.as_str(),
                a.required,
                a.complete,
                a.doc.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        args,
        [
            ("target", "choice", true, true, Some("A branch")),
            ("base", "thread", false, false, None),
            ("note", "text", false, false, None),
        ]
    );
    let json = to_json(&m);
    assert_eq!(json["commands"]["review"]["aliases"][0], "rv");
    assert_eq!(json["commands"]["review"]["args"][0]["complete"], true);
}

#[test]
fn a_command_arg_and_alias_are_checked() {
    let cmd = "[commands.review]\ndescription = \"d\"\n";
    let bad_kind = format!("{cmd}[commands.review.args.target]\nkind = \"branch\"\n");
    assert!(said(&bad_kind, &["commands", "review", "args", "target", "kind"]).contains("choice"));
    let completes =
        format!("{cmd}[commands.review.args.target]\nkind = \"path\"\ncomplete = true\n");
    assert!(
        said(
            &completes,
            &["commands", "review", "args", "target", "complete"]
        )
        .contains("only a choice")
    );
    let late =
        format!("{cmd}[commands.review.args.a]\n[commands.review.args.b]\nrequired = true\n");
    assert!(said(&late, &["commands", "review", "args", "b", "required"]).contains("after"));
    let unknown = format!("{cmd}[commands.review.args.a]\nkinds = \"text\"\n");
    assert!(read(&unknown).is_err());
    let bad_alias = "[commands.review]\ndescription = \"d\"\naliases = [\"Bad Name\"]\n";
    assert!(said(bad_alias, &["commands", "review", "aliases", "0"]).contains("command name"));
    let own = "[commands.review]\ndescription = \"d\"\naliases = [\"review\"]\n";
    assert!(said(own, &["commands", "review", "aliases", "0"]).contains("its own name"));
    // One name runs one command of a plugin.
    let other = "[commands.review]\ndescription = \"d\"\naliases = [\"rv\"]\n\
                 [commands.rv]\ndescription = \"d\"\n";
    assert!(said(other, &["commands", "review", "aliases", "0"]).contains("/rv"));
    let twice = "[commands.a]\ndescription = \"d\"\naliases = [\"x\"]\n\
                 [commands.b]\ndescription = \"d\"\naliases = [\"x\"]\n";
    assert!(said(twice, &["commands", "b", "aliases", "0"]).contains("alias of /a"));
}

#[test]
fn a_usage_names_its_own_command() {
    for usage in ["wt new", "/other <name>", "/wtx"] {
        let extra = format!("[commands.wt]\ndescription = \"d\"\nusage = \"{usage}\"\n");
        let said = said(&extra, &["commands", "wt", "usage"]);
        assert!(said.contains("/wt"), "{usage}: {said}");
    }
    let bad_type = "[commands.wt]\ndescription = \"d\"\nneeds_thread = \"yes\"\n";
    assert!(said(bad_type, &["commands", "wt", "needs_thread"]).contains("true or false"));
}

#[test]
fn schema_2_keeps_a_command_to_its_description() {
    let text = "schema = 2\nname = \"demo\"\nversion = \"0.1.0\"\ndescription = \"d\"\n\
                [h7]\napi = \"^1\"\n[commands.wt]\ndescription = \"d\"\nusage = \"/wt\"\n";
    let problems = parse(text, "plugin.toml").unwrap_err();
    assert!(
        problems
            .iter()
            .any(|p| p.key == ["commands", "wt", "usage"]),
        "{problems:?}"
    );
}

/// Plugin API v3 spec 18.3: these keys are kept for later features, so a
/// manifest that uses one is refused with its own code, at the key.
#[test]
fn a_reserved_key_is_refused_with_its_code() {
    for schema in [3, 4] {
        let head = HEAD.replace("schema = 3", &format!("schema = {schema}"));
        for key in ["triggers", "shell_hooks", "mcp_servers", "import", "bridge"] {
            let text = format!("{head}[{key}]\nx = 1\n");
            let problems = parse(&text, "plugin.toml").unwrap_err();
            let at: Vec<_> = problems.iter().filter(|p| p.key == [key]).collect();
            assert_eq!(at.len(), 1, "schema {schema}, {key}: {problems:?}");
            let p = at[0];
            assert_eq!(p.code.as_str(), "h7/manifest_reserved", "{key}");
            assert_eq!(p.level.as_str(), "error", "{key}");
            assert!(p.message.contains(&format!("[{key}]")), "{}", p.message);
            assert!(p.message.contains("not in this H7"), "{}", p.message);
        }
    }
    // A plain value is refused too, not only a table.
    let problems = read("import = \"x\"\n").unwrap_err();
    assert!(
        (problems.iter()).any(|p| p.key == ["import"] && p.code.as_str() == "h7/manifest_reserved"),
        "{problems:?}"
    );
}

#[test]
fn a_manifest_without_reserved_keys_reads_as_before() {
    for schema in [3, 4] {
        let text = HEAD.replace("schema = 3", &format!("schema = {schema}"));
        let m = parse(&text, "plugin.toml").unwrap();
        assert!(m.warnings.is_empty(), "{:?}", m.warnings);
    }
    // An `x-` key of the same name is still free.
    assert!(read("[x-triggers]\na = 1\n").is_ok());
}
