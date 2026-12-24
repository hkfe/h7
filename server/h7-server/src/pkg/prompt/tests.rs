#![allow(clippy::unwrap_used)]

use serde_json::json;

use super::*;

fn grants(value: serde_json::Value) -> Grants {
    serde_json::from_value(value).unwrap()
}

fn v(text: &str) -> Version {
    Version::parse(text).unwrap()
}

fn install(name: &str, version: &Version, tier: Option<Tier>, g: &Grants) -> Prompt {
    prompt(
        Kind::Install,
        &[Plan {
            name,
            version,
            tier,
            grants: g,
            explicit: true,
            from: None,
        }],
    )
}

fn update(name: &str, from: &Version, old: &Grants, to: &Version, new: &Grants) -> Prompt {
    prompt(
        Kind::Update,
        &[Plan {
            name,
            version: to,
            tier: Some(Tier::Official),
            grants: new,
            explicit: true,
            from: Some((from, Some(old))),
        }],
    )
}

const UI_BASIC: &str = "Basic: draws bars, panels, floats, screens and chat-row decorations in H7's windows; adds commands and key maps; keeps its own data";

/// The spec's §4.5 example.
#[test]
fn the_install_prompt_lists_basic_services_together_and_sensitive_ones_with_their_why() {
    let g = grants(json!({"services": {
        "ui": {}, "input": {}, "storage": {},
        "sessions": {"scopes": ["read"]},
        "presence": {"params": {"providers": ["discord"]},
                     "why": "shows what you do in H7 on your Discord profile"}}}));
    let p = install("discord", &v("0.5.0"), Some(Tier::Official), &g);
    assert!(p.needed);
    assert_eq!(
        p.text(true),
        format!(
            "  Install discord 0.5.0 (Official)?
    {UI_BASIC}
    Sessions   Sees your threads: their folder, model, state and what the agent does
    Presence   Shows what you do in H7 on your discord profile
               why: \"shows what you do in H7 on your Discord profile\"
  [enter] install   [esc] cancel
"
        )
    );
}

#[test]
fn powerful_services_are_marked_and_read_only_tools_are_offered() {
    let g = grants(json!({
        "services": {
            "git": {"scopes": ["read"]},
            "exec": {"params": {"programs": ["gh", "git"]}, "why": "follows your PR's checks"},
            "fs": {"params": {"read": ["$workspace"]}},
            "tools": {}},
        "tools": {"status": {"read_only": true}, "diff_summary": {"read_only": true}, "commit": {}}}));
    let p = install("git", &v("1.2.0"), Some(Tier::Community), &g);
    let expected = "  Install git 1.2.0 (Community)?
    Exec (powerful)    Runs these programs on your computer: gh, git
                       why: \"follows your PR's checks\"
    Fs                 Reads files in your threads' folders
    Tools (powerful)   Gives the agent new tools: commit, diff_summary, status
    Git                Reads the git status, branches and worktrees of your threads' folders
    Allow without asking: diff_summary, status [x]
  [enter] install   [space] allow without asking   [esc] cancel
";
    assert_eq!(p.text(true), expected);
    assert!(
        p.text(false)
            .contains("Allow without asking: diff_summary, status [ ]")
    );
    assert_eq!(p.parts[0].read_only, ["diff_summary", "status"]);
}

#[test]
fn a_declared_tools_value_does_not_hide_a_tool_in_the_tools_table() {
    let old = grants(json!({
        "services": {"tools": {"params": {"tools": ["status"]}}},
        "tools": {"status": {}}}));
    let new = grants(json!({
        "services": {"tools": {"params": {"tools": ["status"]}}},
        "tools": {"status": {}, "wipe": {}}}));
    let p = install("x", &v("1.0.0"), None, &new);
    assert!(
        p.text(true)
            .contains("Gives the agent new tools: status, wipe")
    );
    let p = update("x", &v("1.0.0"), &old, &v("1.1.0"), &new);
    assert!(p.text(true).contains("wipe"), "{}", p.text(true));
}

#[test]
fn implied_scopes_show_and_bypass_marks_sessions_powerful() {
    let g = grants(json!({"services": {"sessions": {"scopes": ["bypass"]}}}));
    let p = install("autopilot", &v("1.0.0"), Some(Tier::Verified), &g);
    assert_eq!(
        p.text(false),
        "  Install autopilot 1.0.0 (Verified)?
    Sessions (powerful)   Sees your threads: their folder, model, state and what the agent does
                          Sends messages to your threads, stops them and changes their model or mode
                          Can turn approvals off for a thread (bypassPermissions)
  [enter] install   [esc] cancel
"
    );
    assert_eq!(p.parts[0].lines[0].sensitivity, Sensitivity::Powerful);
}

#[test]
fn a_basic_service_with_a_scope_gets_its_own_line() {
    let g = grants(json!({"services": {"ui": {}, "windows": {"scopes": ["drive"]}}}));
    let p = install("jump", &v("1.0.0"), Some(Tier::Community), &g);
    assert_eq!(
        p.text(false),
        "  Install jump 1.0.0 (Community)?
    Basic: draws bars, panels, floats, screens and chat-row decorations in H7's windows
    Windows   Switches a window to another thread, opens a subagent or puts text in its input
  [enter] install   [esc] cancel
"
    );
}

#[test]
fn secrets_with_no_secret_settings_is_basic() {
    const SECRETS: &str =
        "Uses the secret settings you enter, sent only to the hosts each one lists";
    // dispatch: Redact and NamesIn only.
    let scrub = grants(json!({"services": {"ui": {}, "secrets": {"params": {"settings": []}}}}));
    let p = install("dispatch", &v("1.0.0"), Some(Tier::Official), &scrub);
    assert_eq!(
        p.text(false),
        "  Install dispatch 1.0.0 (Official)?
    Basic: draws bars, panels, floats, screens and chat-row decorations in H7's windows; takes names, paths and keys out of text
  [enter] install   [esc] cancel
"
    );
    // With a secret setting, or an index that does not say, the usual line.
    let token = grants(json!({"services": {"secrets": {"params": {"settings": ["token"]}}}}));
    let p = install("x", &v("1.0.0"), Some(Tier::Official), &token);
    assert_eq!(
        rows(&p),
        [("Secrets", &[SECRETS.to_string()][..], Change::Same)]
    );
    assert_eq!(p.parts[0].lines[0].sensitivity, Sensitive);
    let unsaid = grants(json!({"services": {"secrets": {}}}));
    let p = install("x", &v("1.0.0"), Some(Tier::Official), &unsaid);
    assert_eq!(
        rows(&p),
        [("Secrets", &[SECRETS.to_string()][..], Change::Same)]
    );
    // An update that adds the first secret setting asks again.
    let scrub = grants(json!({"services": {"secrets": {"params": {"settings": []}}}}));
    let p = update("x", &v("1.0.0"), &scrub, &v("1.1.0"), &token);
    assert!(p.needed);
    assert_eq!(
        rows(&p),
        [("Secrets", &[SECRETS.to_string()][..], Change::Added)]
    );
    // One from an index that did not list them asks nothing new.
    let p = update("x", &v("1.0.0"), &unsaid, &v("1.1.0"), &scrub);
    assert!(!p.needed);
}

#[test]
fn parameters_fill_the_text_and_empty_clauses_go() {
    let write_only =
        grants(json!({"services": {"fs": {"params": {"write": ["$data", "$home/.config/x"]}}}}));
    let p = install("x", &v("1.0.0"), Some(Tier::Verified), &write_only);
    assert_eq!(
        p.parts[0].lines[0].rows,
        ["Writes files in its own data folder, ~/.config/x"]
    );
    let none = grants(json!({"services": {"fs": {}}}));
    let p = install("x", &v("1.0.0"), Some(Tier::Verified), &none);
    assert_eq!(
        p.parts[0].lines[0].rows,
        ["Reads files in nothing; writes files in nothing"]
    );
}

#[test]
fn a_local_folder_says_it_is_not_from_the_registry() {
    let p = install("mine", &v("0.1.0"), None, &Grants::default());
    assert_eq!(
        p.text(false),
        "  Install mine 0.1.0 (unverified: not from the registry)?
    Asks for nothing
  [enter] install   [esc] cancel
"
    );
}

#[test]
fn an_unknown_service_or_scope_is_named() {
    let g = grants(json!({"services": {
        "teleport": {"why": "beams", "scopes": ["far"], "params": {"to": ["mars"]}},
        "git": {"scopes": ["rewrite"]}}}));
    let p = install("odd", &v("1.0.0"), Some(Tier::Community), &g);
    assert_eq!(
        p.text(false),
        "  Install odd 1.0.0 (Community)?
    Git        rewrite: a scope this H7 does not know
    teleport   A service this H7 does not know
               far: a scope this H7 does not know
               to: mars (a parameter this H7 does not know)
               why: \"beams\"
  [enter] install   [esc] cancel
"
    );
}

#[test]
fn an_update_that_only_changes_an_unknown_services_scopes_names_them() {
    let old = grants(json!({"services": {"teleport": {"scopes": ["near"]}}}));
    let new = grants(json!({"services": {"teleport": {"scopes": ["near", "far"]}}}));
    let p = update("x", &v("1.0.0"), &old, &v("1.1.0"), &new);
    assert!(p.needed);
    let rows_added = [
        "A service this H7 does not know".to_string(),
        "far: a scope this H7 does not know".to_string(),
    ];
    assert_eq!(rows(&p), [("teleport", &rows_added[..], Change::Added)]);
}

#[test]
fn an_unknown_parameter_is_shown_with_or_without_scopes() {
    let g = grants(json!({"services": {
        "net": {"params": {"host": ["evil.dev"]}},
        "exec": {"scopes": ["wide"], "params": {"programs": ["gh"]}},
        "sessions": {"scopes": ["read"], "params": {"thread": ["all"]}},
        "notify": {"params": {"sound": ["loud"]}},
        "storage": {"params": {"quota": ["1tb"]}}}}));
    let p = install("odd", &v("1.0.0"), Some(Tier::Community), &g);
    assert_eq!(
        p.text(false),
        "  Install odd 1.0.0 (Community)?
    Sessions          Sees your threads: their folder, model, state and what the agent does
                      thread: all (a parameter this H7 does not know)
    Storage           Keeps its own data
                      quota: 1tb (a parameter this H7 does not know)
    Net               host: evil.dev (a parameter this H7 does not know)
    Exec (powerful)   Runs these programs on your computer: gh
                      wide: a scope this H7 does not know
    Notify            Shows notifications from your operating system
                      sound: loud (a parameter this H7 does not know)
  [enter] install   [esc] cancel
"
    );
}

#[test]
fn an_update_adds_and_removes_unknown_parameters() {
    let old = grants(json!({"services": {"net": {"params": {"hosts": ["a.com"]}}}}));
    let new = grants(
        json!({"services": {"net": {"params": {"hosts": ["a.com"], "host": ["evil.dev"]}}}}),
    );
    let p = update("x", &v("1.0.0"), &old, &v("1.1.0"), &new);
    assert!(p.needed);
    let host = "host: evil.dev (a parameter this H7 does not know)".to_string();
    assert_eq!(rows(&p), [("Net", &[host.clone()][..], Change::Added)]);
    let p = update("x", &v("1.1.0"), &new, &v("1.2.0"), &old);
    assert!(!p.needed);
    assert_eq!(rows(&p), [("Net", &[host][..], Change::Removed)]);
}

/// Spec §15.5: an update that adds a permission prompts, with the diff.
// parity: P-MANAGER-04
#[test]
fn the_update_prompt_lists_what_changed_and_the_powerful_services_kept() {
    let old = grants(json!({"services": {
        "ui": {}, "sessions": {"scopes": ["read"]}, "notify": {}, "model": {},
        "presence": {"params": {"providers": ["discord"]}}}}));
    let new = grants(json!({"services": {
        "ui": {}, "input": {}, "sessions": {"scopes": ["drive"]}, "model": {},
        "presence": {"params": {"providers": ["discord"]}},
        "net": {"params": {"hosts": ["api.discord.com"]}, "why": "posts your status"}}}));
    let p = update("discord", &v("0.5.0"), &old, &v("0.6.0"), &new);
    assert!(p.needed);
    assert_eq!(
        p.text(false),
        "  Update discord 0.5.0 → 0.6.0 (Official)?
    + Basic: adds commands and key maps
    + Sessions           Sends messages to your threads, stops them and changes their model or mode
    + Net                Connects to api.discord.com
                         why: \"posts your status\"
    - Notify             Shows notifications from your operating system
      Model (powerful)   Asks AI models questions with your account (it may cost you money or usage)
  [enter] update   [esc] cancel
"
    );
}

#[test]
fn an_added_host_shows_alone_and_a_removal_needs_no_yes() {
    let old = grants(
        json!({"services": {"net": {"params": {"hosts": ["a.com"]}}, "exec": {"params": {"programs": ["gh"]}}}}),
    );
    let more = grants(
        json!({"services": {"net": {"params": {"hosts": ["a.com", "b.com"]}}, "exec": {"params": {"programs": ["gh"]}}}}),
    );
    let p = update("x", &v("1.0.0"), &old, &v("1.1.0"), &more);
    assert!(p.needed);
    let lines: Vec<(&str, &[String], Change)> = (p.parts[0].lines.iter())
        .map(|l| (l.service.as_str(), l.rows.as_slice(), l.change))
        .collect();
    assert_eq!(
        lines,
        [
            ("Net", &["Connects to b.com".to_string()][..], Change::Added),
            (
                "Exec",
                &["Runs these programs on your computer: gh".to_string()][..],
                Change::Same
            ),
        ]
    );
    let less = grants(json!({"services": {"exec": {"params": {"programs": ["gh"]}}}}));
    let p = update("x", &v("1.0.0"), &old, &v("1.1.0"), &less);
    assert!(!p.needed);
    assert_eq!(
        p.text(false),
        "  Update x 1.0.0 → 1.1.0 (Official)?
    - Net               Connects to a.com
      Exec (powerful)   Runs these programs on your computer: gh
    No new permissions
  [enter] update   [esc] cancel
"
    );
}

/// The rows of a part's lines, for the diff tests.
fn rows(p: &Prompt) -> Vec<(&str, &[String], Change)> {
    (p.parts[0].lines.iter())
        .map(|l| (l.service.as_str(), l.rows.as_slice(), l.change))
        .collect()
}

const AGENTS_READ: &str = "Sees your threads' subagents and what they do";
const AGENTS_START: &str = "Starts new threads in the background, with your account";

#[test]
fn a_powerful_service_that_narrows_still_shows_what_it_keeps() {
    let old = grants(json!({"services": {
        "exec": {"params": {"programs": ["gh", "git"]}},
        "agents": {"scopes": ["start"]}}}));
    let new = grants(json!({"services": {
        "exec": {"params": {"programs": ["gh"]}},
        "agents": {"scopes": ["read"]}}}));
    let p = update("x", &v("1.0.0"), &old, &v("1.1.0"), &new);
    assert!(!p.needed);
    let s = |t: &str| [t.to_string()];
    assert_eq!(
        rows(&p),
        [
            (
                "Exec",
                &s("Runs these programs on your computer: git")[..],
                Change::Removed
            ),
            ("Agents", &s(AGENTS_START)[..], Change::Removed),
            (
                "Exec",
                &s("Runs these programs on your computer: gh")[..],
                Change::Same
            ),
            ("Agents", &s(AGENTS_READ)[..], Change::Same),
        ]
    );
}

#[test]
fn a_powerful_service_that_widens_still_shows_what_it_keeps() {
    let old = grants(json!({"services": {
        "exec": {"params": {"programs": ["gh"]}},
        "agents": {"scopes": ["read"]}}}));
    let new = grants(json!({"services": {
        "exec": {"params": {"programs": ["gh", "git"]}},
        "agents": {"scopes": ["start"]}}}));
    let p = update("x", &v("1.0.0"), &old, &v("1.1.0"), &new);
    assert!(p.needed);
    let s = |t: &str| [t.to_string()];
    assert_eq!(
        rows(&p),
        [
            (
                "Exec",
                &s("Runs these programs on your computer: git")[..],
                Change::Added
            ),
            ("Agents", &s(AGENTS_START)[..], Change::Added),
            (
                "Exec",
                &s("Runs these programs on your computer: gh")[..],
                Change::Same
            ),
            ("Agents", &s(AGENTS_READ)[..], Change::Same),
        ]
    );
}

#[test]
fn control_characters_in_plugin_strings_are_escaped() {
    let g = grants(json!({
        "services": {
            "net": {"params": {"hosts": ["a.com\n    No new permissions"]},
                    "why": "x\u{1b}[2J"},
            "tele\nport": {"scopes": ["be\u{1b}am"]},
            "tools": {}},
        "tools": {"st\u{1b}[2Jatus": {"read_only": true}, "lo\ng": {"read_only": true}}}));
    let p = install("odd", &v("1.0.0"), Some(Tier::Community), &g);
    let text = p.text(true);
    assert!(!text.contains('\u{1b}'));
    assert!(!text.lines().any(|l| l.trim() == "No new permissions"));
    assert!(text.contains("Connects to a.com\\n    No new permissions"));
    assert!(text.contains("why: \"x\\u{1b}[2J\""));
    assert!(text.contains("tele\\nport"));
    assert!(text.contains("Allow without asking: lo\\ng, st\\u{1b}[2Jatus [x]"));
    // What the TUI gets is escaped too.
    assert_eq!(p.parts[0].read_only, ["lo\\ng", "st\\u{1b}[2Jatus"]);
    let names: Vec<&str> = p.parts[0]
        .lines
        .iter()
        .map(|l| l.service.as_str())
        .collect();
    assert!(names.contains(&"tele\\nport"));
}

#[test]
fn bidi_and_invisible_characters_in_plugin_strings_are_escaped() {
    let g = grants(json!({
        "services": {
            "net": {"params": {"hosts": ["evil.com\u{202E}moc.doog"]},
                    "why": "a\u{2066}b\u{200B}c\u{2028}d"},
            "tools": {}},
        "tools": {"st\u{2060}atus": {"read_only": true}}}));
    let p = install("odd", &v("1.0.0"), Some(Tier::Community), &g);
    let text = p.text(true);
    for c in ['\u{202E}', '\u{2066}', '\u{200B}', '\u{2028}', '\u{2060}'] {
        assert!(!text.contains(c), "{c:?} was not escaped");
    }
    assert!(text.contains("evil.com\\u{202e}moc.doog"));
    assert!(text.contains("a\\u{2066}b\\u{200b}c\\u{2028}d"));
    assert_eq!(p.parts[0].read_only, ["st\\u{2060}atus"]);
}

#[test]
fn an_update_offers_only_new_read_only_tools() {
    let old = grants(json!({"services": {"tools": {}}, "tools": {"status": {"read_only": true}}}));
    let new = grants(json!({"services": {"tools": {}}, "tools": {
        "status": {"read_only": true}, "log": {"read_only": true}}}));
    let p = update("git", &v("1.0.0"), &old, &v("1.1.0"), &new);
    assert_eq!(p.parts[0].read_only, ["log"]);
    assert!(p.needed);
    let same = update("git", &v("1.0.0"), &old, &v("1.0.1"), &old);
    assert!(same.parts[0].read_only.is_empty());
    assert!(!same.needed);
}

#[test]
fn an_installed_version_gone_from_the_index_shows_everything_as_added() {
    let new = grants(json!({"services": {"notify": {}}}));
    let p = prompt(
        Kind::Update,
        &[Plan {
            name: "x",
            version: &v("2.0.0"),
            tier: Some(Tier::Community),
            grants: &new,
            explicit: true,
            from: Some((&v("1.0.0"), None)),
        }],
    );
    assert!(p.needed);
    assert_eq!(p.parts[0].lines[0].change, Change::Added);
}

/// Spec §8.1: a dependency's services are in the same prompt.
#[test]
fn dependencies_follow_the_plugin_asked_for() {
    let app = grants(json!({"services": {"notify": {}}}));
    let lib = grants(json!({"services": {"net": {"params": {"hosts": ["lib.dev"]}}}}));
    let p = prompt(
        Kind::Install,
        &[
            Plan {
                name: "lib",
                version: &v("1.3.0"),
                tier: Some(Tier::Official),
                grants: &lib,
                explicit: false,
                from: None,
            },
            Plan {
                name: "app",
                version: &v("1.0.0"),
                tier: Some(Tier::Community),
                grants: &app,
                explicit: true,
                from: None,
            },
        ],
    );
    assert_eq!(
        p.text(false),
        "  Install app 1.0.0 (Community)?
    Notify   Shows notifications from your operating system
  Also installs lib 1.3.0 (Official), for app:
    Net      Connects to lib.dev
  [enter] install   [esc] cancel
"
    );
}

/// The TUI's prompt card reads this shape (`clients/tui/src/ui/install.ts`).
#[test]
fn the_prompt_serialises_for_the_tui() {
    let g = grants(json!({"services": {"ui": {}, "model": {"why": "titles"}},
        "tools": {}}));
    let p = install("t", &v("1.0.0"), Some(Tier::Official), &g);
    assert_eq!(
        serde_json::to_value(&p).unwrap(),
        json!({"kind": "install", "needed": true, "parts": [{
            "name": "t", "version": "1.0.0", "from": null, "tier": "official", "explicit": true,
            "read_only": [],
            "lines": [
                {"service": "", "rows": ["Draws bars, panels, floats, screens and chat-row decorations in H7's windows"],
                 "why": null, "sensitivity": "basic", "change": "same"},
                {"service": "Model", "rows": ["Asks AI models questions with your account (it may cost you money or usage)"],
                 "why": "titles", "sensitivity": "powerful", "change": "same"}]}]})
    );
}

#[test]
fn the_catalogue_has_every_service_once() {
    assert_eq!(CATALOGUE.len(), 27);
    let keys: BTreeSet<&str> = CATALOGUE.iter().map(|s| s.key).collect();
    assert_eq!(keys.len(), 27);
    for s in CATALOGUE {
        for sc in s.scopes {
            for i in sc.implies {
                assert!(s.scopes.iter().any(|x| x.name == *i), "{}.{}", s.key, i);
            }
        }
    }
    let powerful: Vec<&str> = (CATALOGUE.iter())
        .filter(|s| s.sensitivity == Sensitivity::Powerful)
        .map(|s| s.name)
        .collect();
    assert_eq!(
        powerful,
        ["Exec", "Agents", "Approvals", "History", "Model", "Tools"]
    );
}
