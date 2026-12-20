//! A plugin's settings as a form: built from its manifest and config.toml,
//! saved only when every value is right, refused when the file changed
//! since, defaults removed from the file, and a reset in one write.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use h7_core::Core;
use h7_lua::{FieldKind, FormAnswer, FormOp, Scripts, Setup, UiPiece};
use serde_json::{Value, json};

const MANIFEST: &str = r#"schema = 2
name = "greeter"
version = "1.0.0"
description = "Greets"

[h7]
api = "^1"

[settings.greeting]
type = "string"
default = "hi"
max_len = 10
title = "Greeting"
help = "What it says."

[settings.count]
type = "int"
default = 2
min = 0
max = 9
title = "Count"

[settings.loud]
type = "bool"
default = false
title = "Loud"
renamed_from = "shout"

[settings.mood]
type = "enum"
values = ["calm", "wild"]
default = "calm"
title = "Mood"
advanced = true

[settings.words]
type = "list"
item = "string"
default = []
title = "Words"

[settings.ports]
type = "list"
item = "int"
default = []
title = "Ports"
advanced = true

[settings.limit]
type = "int"
optional = true
default = 5
title = "Limit"
advanced = true

[settings.old_a]
type = "bool"
default = false
renamed_from = "old"
advanced = true

[settings.old_b]
type = "bool"
default = false
renamed_from = "old"
advanced = true

[settings.token]
type = "string"
optional = true
secret = true
title = "Token"
"#;

struct World {
    _temp: tempfile::TempDir,
    home: PathBuf,
    scripts: Scripts,
}

impl World {
    fn new(config: &str) -> World {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("h7");
        let plugin = home.join("scripts").join("greeter");
        fs::create_dir_all(&plugin).unwrap();
        fs::write(plugin.join("plugin.toml"), MANIFEST).unwrap();
        fs::write(plugin.join("init.luau"), "-- greets").unwrap();
        fs::write(home.join("config.toml"), config).unwrap();
        let core = Arc::new(Core::new(home.clone(), temp.path().join("claude")).unwrap());
        let scripts = Scripts::load_with(Setup {
            dirs: vec![home.join("scripts")],
            core: Some(core),
            ..Setup::default()
        });
        World {
            _temp: temp,
            home,
            scripts,
        }
    }

    fn config(&self) -> String {
        fs::read_to_string(self.home.join("config.toml")).unwrap()
    }

    fn form(&self) -> UiPiece {
        self.scripts.settings_form("greeter").unwrap()
    }

    fn reply(&self, rev: &str, op: FormOp, values: &[(&str, Value)]) -> UiPiece {
        let values: BTreeMap<String, Value> = values
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect();
        match self
            .scripts
            .settings_reply("greeter", rev, &op, &values)
            .unwrap()
        {
            FormAnswer::Again(piece) => *piece,
            FormAnswer::Closed => panic!("closed"),
        }
    }
}

fn parts(piece: &UiPiece) -> (String, Option<String>, Vec<h7_lua::FormField>) {
    match piece {
        UiPiece::Form {
            rev, note, fields, ..
        } => (rev.clone(), note.clone(), fields.clone()),
        other => panic!("not a form: {other:?}"),
    }
}

fn field<'a>(fields: &'a [h7_lua::FormField], id: &str) -> &'a h7_lua::FormField {
    fields.iter().find(|f| f.id == id).unwrap()
}

#[test]
fn the_form_has_each_setting_with_its_value_kind_and_default() {
    let w = World::new("[plugins.greeter]\ncount = 5\n\n[greeter]\nshout = true\n");
    let piece = w.form();
    let UiPiece::Form { key, title, .. } = &piece else {
        panic!()
    };
    assert_eq!(key, "settings:greeter");
    assert_eq!(title, "greeter settings");
    let (rev, note, fields) = parts(&piece);
    assert_eq!(rev.len(), 64);
    assert_eq!(note, None);
    let ids: Vec<&str> = fields.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "greeting", "count", "loud", "mood", "words", "ports", "limit", "old_a", "old_b",
            "token"
        ]
    );
    let greeting = field(&fields, "greeting");
    assert_eq!(greeting.label, "Greeting");
    assert_eq!(greeting.help.as_deref(), Some("What it says."));
    assert_eq!(greeting.value, json!("hi"));
    assert!(matches!(
        greeting.kind,
        FieldKind::Text {
            max_len: Some(10),
            ..
        }
    ));
    let count = field(&fields, "count");
    assert_eq!(
        (count.value.clone(), count.default.clone()),
        (json!(5), json!(2))
    );
    assert!(matches!(
        count.kind,
        FieldKind::Number { integer: true, .. }
    ));
    // The legacy table's old name still counts.
    assert_eq!(field(&fields, "loud").value, json!(true));
    let mood = field(&fields, "mood");
    assert!(mood.advanced);
    assert!(matches!(&mood.kind, FieldKind::Choice { options, free: false } if options.len() == 2));
    assert!(matches!(
        field(&fields, "words").kind,
        FieldKind::TextList { .. }
    ));
    let token = field(&fields, "token");
    assert!(token.secret);
    assert_eq!(token.value, json!({"set": false}));
}

#[test]
fn a_save_writes_the_values_and_drops_defaults_and_old_names() {
    let w = World::new(
        "# mine\nmodel = \"opus\"\n\n[plugins.greeter]\ncount = 5\n\n[greeter]\nshout = true\n",
    );
    let (rev, ..) = parts(&w.form());
    let piece = w.reply(
        &rev,
        FormOp::Save,
        &[
            ("count", json!(2)),
            ("loud", json!(false)),
            ("greeting", json!("hello")),
            ("words", json!(["a", "b"])),
        ],
    );
    let (next, note, fields) = parts(&piece);
    assert_ne!(next, rev);
    assert_eq!(note.as_deref(), Some("saved"));
    assert_eq!(field(&fields, "greeting").value, json!("hello"));
    assert_eq!(field(&fields, "count").value, json!(2));
    let config = w.config();
    let table: toml::Table = toml::from_str(&config).unwrap();
    let own = table["plugins"]["greeter"].as_table().unwrap();
    assert_eq!(own.get("greeting").and_then(|v| v.as_str()), Some("hello"));
    // Back to the default: out of the file, and the old name with it.
    assert!(own.get("count").is_none(), "{config}");
    assert!(own.get("loud").is_none(), "{config}");
    assert!(table["greeter"].get("shout").is_none(), "{config}");
    assert!(config.starts_with("# mine"), "{config}");
}

#[test]
fn a_wrong_value_saves_nothing_and_comes_back_on_its_field() {
    let w = World::new("[plugins.greeter]\ncount = 5\n");
    let before = w.config();
    let (rev, ..) = parts(&w.form());
    let piece = w.reply(
        &rev,
        FormOp::Save,
        &[
            ("count", json!(42)),
            ("greeting", json!("fine")),
            ("mood", json!("odd")),
        ],
    );
    let (again, note, fields) = parts(&piece);
    assert_eq!(again, rev);
    assert!(note.unwrap().starts_with("not saved"));
    assert!(
        field(&fields, "count")
            .error
            .as_deref()
            .unwrap()
            .contains("maximum")
    );
    assert!(field(&fields, "mood").error.is_some());
    assert_eq!(field(&fields, "greeting").error, None);
    assert_eq!(w.config(), before);
}

#[test]
fn a_save_based_on_an_old_revision_is_refused_and_reloaded() {
    let w = World::new("[plugins.greeter]\ncount = 5\n");
    let (rev, ..) = parts(&w.form());
    // Another window, or a hand edit, changes the file meanwhile.
    fs::write(w.home.join("config.toml"), "[plugins.greeter]\ncount = 7\n").unwrap();
    let piece = w.reply(&rev, FormOp::Save, &[("count", json!(3))]);
    let (fresh, note, fields) = parts(&piece);
    assert_ne!(fresh, rev);
    assert!(note.unwrap().contains("h7/stale_form"));
    assert_eq!(field(&fields, "count").value, json!(7));
    assert_eq!(w.config(), "[plugins.greeter]\ncount = 7\n");
}

#[test]
fn a_reset_clears_the_key_its_old_name_and_the_legacy_one() {
    let w = World::new("[plugins.greeter]\nloud = true\nshout = true\n\n[greeter]\nloud = true\n");
    let (rev, ..) = parts(&w.form());
    let piece = w.reply(
        &rev,
        FormOp::Reset {
            field: "loud".into(),
        },
        &[],
    );
    let (_, note, fields) = parts(&piece);
    assert_eq!(note.as_deref(), Some("Loud reset to its default"));
    assert_eq!(field(&fields, "loud").value, json!(false));
    let table: toml::Table = toml::from_str(&w.config()).unwrap();
    assert!(table["plugins"]["greeter"].as_table().unwrap().is_empty());
    assert!(table["greeter"].as_table().unwrap().is_empty());
}

#[test]
fn a_secret_or_an_unknown_key_is_never_written() {
    let w = World::new("");
    let (rev, ..) = parts(&w.form());
    let piece = w.reply(
        &rev,
        FormOp::Save,
        &[("token", json!("abc")), ("nope", json!(1))],
    );
    let (_, _, fields) = parts(&piece);
    assert!(field(&fields, "token").error.is_some());
    assert_eq!(w.config(), "");
}

#[test]
fn cancel_closes_and_a_plugin_without_settings_has_no_form() {
    let w = World::new("");
    let (rev, ..) = parts(&w.form());
    let closed = w
        .scripts
        .settings_reply("greeter", &rev, &FormOp::Cancel, &BTreeMap::new())
        .unwrap();
    assert_eq!(closed, FormAnswer::Closed);
    assert!(
        w.scripts
            .settings_form("nobody")
            .unwrap_err()
            .contains("no plugin")
    );
}

#[test]
fn a_wrong_value_on_a_stale_form_is_refused_as_stale() {
    let w = World::new("[plugins.greeter]\ncount = 5\n");
    let (rev, ..) = parts(&w.form());
    fs::write(w.home.join("config.toml"), "[plugins.greeter]\ncount = 7\n").unwrap();
    // One value wrong, one right: the form comes back as the file is now,
    // so a retry is based on the new revision and sees the 7.
    let piece = w.reply(
        &rev,
        FormOp::Save,
        &[("count", json!(3)), ("mood", json!("odd"))],
    );
    let (fresh, note, fields) = parts(&piece);
    assert_ne!(fresh, rev);
    assert!(note.unwrap().contains("h7/stale_form"));
    assert_eq!(field(&fields, "count").value, json!(7));
    assert_eq!(field(&fields, "mood").error, None);
}

#[test]
fn a_list_of_numbers_typed_as_text_is_saved_as_numbers() {
    let w = World::new("");
    let (rev, ..) = parts(&w.form());
    let piece = w.reply(
        &rev,
        FormOp::Save,
        &[("ports", json!(["80", " 443", 8080]))],
    );
    let (_, note, fields) = parts(&piece);
    assert_eq!(note.as_deref(), Some("saved"));
    assert_eq!(field(&fields, "ports").value, json!([80, 443, 8080]));
    let (rev, ..) = parts(&piece);
    let piece = w.reply(&rev, FormOp::Save, &[("ports", json!(["eighty"]))]);
    assert!(field(&parts(&piece).2, "ports").error.is_some());
}

#[test]
fn a_setting_with_a_default_cannot_be_unset_but_can_be_reset() {
    let w = World::new("[plugins.greeter]\nlimit = 9\n");
    let (rev, ..) = parts(&w.form());
    let piece = w.reply(&rev, FormOp::Save, &[("limit", Value::Null)]);
    let (_, _, fields) = parts(&piece);
    assert!(
        field(&fields, "limit")
            .error
            .as_deref()
            .unwrap()
            .contains("reset")
    );
    assert!(w.config().contains("limit = 9"));
}

#[test]
fn an_old_name_two_settings_share_stays_when_one_is_saved() {
    let w = World::new("[plugins.greeter]\nold = true\n");
    let (rev, ..) = parts(&w.form());
    let piece = w.reply(&rev, FormOp::Save, &[("old_a", json!(false))]);
    let (_, _, fields) = parts(&piece);
    assert_eq!(field(&fields, "old_b").value, json!(true));
    assert!(w.config().contains("old = true"), "{}", w.config());
}

#[test]
fn a_key_that_is_no_setting_is_named_in_the_note() {
    let w = World::new("");
    let (rev, ..) = parts(&w.form());
    let piece = w.reply(&rev, FormOp::Save, &[("nope", json!(1))]);
    let (_, note, _) = parts(&piece);
    assert_eq!(
        note.as_deref(),
        Some("not saved: not settings of greeter: nope")
    );
    assert_eq!(w.config(), "");
}
