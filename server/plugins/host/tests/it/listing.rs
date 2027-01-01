//! What a manifest offers the catalog: commands, and settings as Options.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_plugins_host::listing::{Listing, listing};
use h7_plugins_host::manifest::parse;
use h7_services_api::pb::catalog::{ActionMode, ArgKind, OptionKind};

fn of(rest: &str) -> Listing {
    let toml =
        format!("schema = 4\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"d\"\n{rest}");
    listing(&parse(&toml, "plugin.toml").unwrap())
}

#[test]
fn each_declared_command_is_listed_with_its_description() {
    let l = of("[commands.usage]\ndescription = \"Tokens by day\"\n\
         [commands.x-private]\ndescription = \"not a command\"\n");
    let got: Vec<(&str, &str, &str)> = l
        .commands
        .iter()
        .map(|c| {
            (
                c.name.as_str(),
                c.description.as_str(),
                c.args_hint.as_str(),
            )
        })
        .collect();
    assert_eq!(got, [("usage", "Tokens by day", "")]);
}

#[test]
fn each_setting_type_maps_to_its_option_kind_and_default() {
    let l = of("[settings.on]\ntype = \"bool\"\ndefault = true\n\
         [settings.days]\ntype = \"int\"\ndefault = 7\n\
         [settings.every_s]\ntype = \"float\"\ndefault = 4\n\
         [settings.name]\ntype = \"string\"\ndefault = \"x\"\n\
         [settings.dir]\ntype = \"path\"\noptional = true\n\
         [settings.small]\ntype = \"model\"\ndefault = \"haiku\"\n\
         [settings.look]\ntype = \"enum\"\nvalues = [\"a\", \"b\"]\ndefault = \"b\"\n");
    let got: Vec<(&str, OptionKind, Option<&str>)> = l
        .options
        .iter()
        .map(|o| {
            (
                o.id.as_str(),
                OptionKind::try_from(o.kind).unwrap(),
                o.default.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("on", OptionKind::Toggle, Some("true")),
            ("days", OptionKind::Number, Some("7")),
            ("every_s", OptionKind::Number, Some("4")),
            ("name", OptionKind::Text, Some("x")),
            ("dir", OptionKind::Text, None),
            ("small", OptionKind::Text, Some("haiku")),
            ("look", OptionKind::Choice, Some("b")),
        ]
    );
    assert!(l.left_out.is_empty());
}

#[test]
fn an_enum_lists_its_values_as_choices_with_their_labels() {
    let l = of(
        "[settings.look]\ntype = \"enum\"\nvalues = [\"a\", \"b\"]\n\
         labels = [\"Alpha\", \"Beta\"]\ndefault = \"a\"\n",
    );
    let choices: Vec<(&str, &str)> = l.options[0]
        .choices
        .iter()
        .map(|c| (c.value.as_str(), c.label.as_str()))
        .collect();
    assert_eq!(choices, [("a", "Alpha"), ("b", "Beta")]);
}

#[test]
fn a_setting_takes_its_title_and_help_and_is_enabled_with_no_value() {
    let l = of("[settings.days]\ntype = \"int\"\ndefault = 7\n\
         title = \"Days\"\nhelp = \"How far back\"\n");
    let o = &l.options[0];
    assert_eq!(
        (o.label.as_str(), o.help.as_str()),
        ("Days", "How far back")
    );
    assert!(o.enabled && o.reason.is_none() && o.value.is_none());
}

#[test]
fn a_list_setting_is_its_items_kind_with_one_default_item_per_line() {
    let l = of("[settings.words]\ntype = \"list\"\nitem = \"string\"\ndefault = [\"a\", \"b\"]\n");
    let o = &l.options[0];
    assert_eq!(
        (o.kind, o.list, o.default.as_deref()),
        (OptionKind::Text as i32, Some(true), Some("a\nb"))
    );
    assert!(l.left_out.is_empty());
}

#[test]
fn a_secret_setting_is_listed_as_a_secret_with_no_value() {
    let l = of(
        "[settings.token]\ntype = \"string\"\nsecret = true\noptional = true\n\
         [services]\nsecrets = \"^1.0\"\n",
    );
    let o = &l.options[0];
    assert_eq!(
        (o.secret, o.enabled, o.value.as_deref()),
        (Some(true), true, None)
    );
}

#[test]
fn each_key_is_listed_as_an_action_under_the_plugins_name() {
    let l = of(
        "[keys.jump]\ndescription = \"Jump to the mark\"\nkeys = [\"ctrl+g\", \"<leader>j\"]\n\
         [keys.pick]\ndescription = \"Pick a row\"\nkeys = []\nmode = \"surface\"\n\
         [keys.x-free]\ndescription = \"not an action\"\nkeys = []\n",
    );
    let got: Vec<(&str, &str, Vec<&str>, ActionMode, &str)> = l
        .actions
        .iter()
        .map(|a| {
            (
                a.id.as_str(),
                a.label.as_str(),
                a.keys.iter().map(String::as_str).collect(),
                ActionMode::try_from(a.mode).unwrap(),
                a.source.as_str(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            (
                "p.jump",
                "Jump to the mark",
                vec!["ctrl+g", "<leader>j"],
                ActionMode::Global,
                ""
            ),
            ("p.pick", "Pick a row", vec![], ActionMode::Surface, ""),
        ]
    );
}

#[test]
fn a_composer_or_transcript_key_is_listed_as_global() {
    let l = of(
        "[keys.send]\ndescription = \"Send\"\nkeys = []\nmode = \"composer\"\n\
         [keys.copy]\ndescription = \"Copy\"\nkeys = []\nmode = \"transcript\"\n",
    );
    let got: Vec<(&str, i32)> = l.actions.iter().map(|a| (a.id.as_str(), a.mode)).collect();
    assert_eq!(
        got,
        [
            ("p.copy", ActionMode::Global as i32),
            ("p.send", ActionMode::Global as i32),
        ]
    );
}

#[test]
fn a_schema_2_key_is_its_own_default_key() {
    let toml = "schema = 2\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"d\"\n\
         [h7]\napi = \"^1\"\n[keys.\"ctrl+g\"]\ndescription = \"Jump\"\n";
    let l = listing(&parse(toml, "plugin.toml").unwrap());
    let a = &l.actions[0];
    assert_eq!(
        (a.id.as_str(), a.keys.as_slice()),
        ("p.ctrl+g", &["ctrl+g".to_owned()][..])
    );
    assert_eq!(a.mode, ActionMode::Global as i32);
}

#[test]
fn a_commands_usage_and_needs_thread_are_listed() {
    let l = of(
        "[commands.wt]\ndescription = \"Worktrees\"\nusage = \"/wt new <name>\"\nneeds_thread = true\n\
         [commands.usage]\ndescription = \"Tokens\"\nusage = \"/usage\"\n\
         [commands.plain]\ndescription = \"Plain\"\n",
    );
    // Name, usage, needs_thread, takes_args.
    type Row<'a> = (&'a str, Option<&'a str>, Option<bool>, Option<bool>);
    let got: Vec<Row<'_>> = l
        .commands
        .iter()
        .map(|c| {
            (
                c.name.as_str(),
                c.usage.as_deref(),
                c.needs_thread,
                c.takes_args,
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("plain", None, None, None),
            ("usage", Some("/usage"), None, Some(false)),
            ("wt", Some("/wt new <name>"), Some(true), Some(true)),
        ]
    );
}

#[test]
fn a_commands_args_make_its_usage_when_it_gives_none() {
    let l = of(
        "[commands.review]\ndescription = \"Review\"\ncategory = \"git\"\naliases = [\"rv\"]\nhidden = true\n\
         [commands.review.args.target]\nkind = \"choice\"\nrequired = true\ncomplete = true\ndoc = \"A branch\"\n\
         [commands.review.args.base]\nkind = \"thread\"\n\
         [commands.wt]\ndescription = \"Worktrees\"\nusage = \"/wt new <name>\"\n\
         [commands.wt.args.name]\n",
    );
    let review = &l.commands[0];
    assert_eq!(review.usage.as_deref(), Some("/review <target> [base]"));
    assert_eq!(review.takes_args, Some(true));
    assert_eq!(
        (
            review.aliases.as_slice(),
            review.category.as_deref(),
            review.hidden
        ),
        (&["rv".to_owned()][..], Some("git"), Some(true))
    );
    let args: Vec<_> = review
        .args
        .iter()
        .map(|a| {
            (
                a.name.as_str(),
                a.kind,
                a.required,
                a.complete,
                a.doc.as_str(),
            )
        })
        .collect();
    assert_eq!(
        args,
        [
            (
                "target",
                ArgKind::Choice as i32,
                Some(true),
                Some(true),
                "A branch"
            ),
            ("base", ArgKind::Thread as i32, None, None, ""),
        ]
    );
    // A usage the manifest gives is kept.
    assert_eq!(l.commands[1].usage.as_deref(), Some("/wt new <name>"));
    assert_eq!(l.commands[1].args[0].kind, ArgKind::Text as i32);
}

#[test]
fn each_declared_tool_is_listed_with_its_model_doc_and_schema() {
    let l = of("[services]\ntools = \"^1.0\"\n\
         [tools.search]\ndescription = \"Search notes\"\n\
         model_doc = \"Finds notes by words.\"\nconfirm = \"Search for {query}\"\n\
         input = { type = \"object\", properties = { query = { type = \"string\" } } }\n\
         [tools.count]\ndescription = \"Count notes\"\n");
    let got: Vec<(&str, &str, Option<&str>, Option<&str>)> = l
        .tools
        .iter()
        .map(|t| {
            (
                t.name.as_str(),
                t.description.as_str(),
                t.model_doc.as_deref(),
                t.confirm.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("count", "Count notes", None, None),
            (
                "search",
                "Search notes",
                Some("Finds notes by words."),
                Some("Search for {query}")
            ),
        ]
    );
    let schema: serde_json::Value = serde_json::from_str(&l.tools[1].input_schema_json).unwrap();
    assert_eq!(schema["properties"]["query"]["type"], "string");
    assert_eq!(l.tools[0].input_schema_json, r#"{"type":"object"}"#);
}
