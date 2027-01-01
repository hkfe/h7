#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Lint (contract spec 6.5, plugin API v3 spec 15, plan V1.20): a client
//! hard-codes only what the schema marks `client`. It reads three sets of
//! names the schema owns, from the schema itself:
//!
//! - the server's built-in commands as `/name` (the generator's
//!   `SERVER_COMMANDS`), less the client commands (`[client_commands]`,
//!   which the schema marks `client`);
//! - action ids: every `actions.*` id (`ACTIONS`) and every plugin action
//!   id a repo plugin declares in its manifest's `[keys.<name>]`
//!   (`<plugin>.<name>`, as the catalog lists it);
//! - the value names of each schema enum.
//!
//! It scans the string literals of `clients/tui/src` and `sdk/ts/src`
//! (not `sdk/ts/src/gen`, tests or test folders). A literal equal to a
//! command or an action id fails, and so does an array literal that holds
//! three or more value names of one enum. One common word such as `"run"`
//! does not.
//!
//! Code that mirrors a generated source on purpose opts out of that
//! source's findings with a comment naming it:
//! `// h7-lint: mirrors ACTIONS`, `mirrors SERVER_COMMANDS`,
//! `mirrors plugin <name>` or `mirrors enum <service key>.<Enum>`. The
//! comment covers its own line when code shares it. Else it covers the
//! next line of code and, when that line leaves a bracket open, the lines
//! up to the one that closes it: one statement, object or function, never
//! the whole file. An opt-out that names no source, or that covers
//! nothing, fails too.
//!
//! Known limits: a name built at run time (`` `/${name}` ``) is not seen,
//! nor is an enum list split over several arrays. A `/` right after `)`
//! is read as a division, so a regex literal there is misread. CI runs
//! the lint for a change to the schema, the client sources or a plugin
//! Rust reads, not for one to another plugin's manifest alone (plugins
//! have their own gates): a key added there is checked at the next run.

use crate::support;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use h7_services_gen::{ir, load, validate};
use support::repo_root;

/// The comment that opts the code after it out of one source's findings.
const OPT_OUT: &str = "h7-lint:";

/// The names the schema owns, each with the source a file names to opt
/// out of it.
struct Facts {
    /// A command (`/model`) or an action id, and its source.
    literals: BTreeMap<String, String>,
    /// Each enum's source (`enum thread.ToolKind`) and value names.
    enums: Vec<(String, BTreeSet<String>)>,
}

impl Facts {
    fn new(literals: &[(&str, &str)], enums: &[(&str, &[&str])]) -> Self {
        Self {
            literals: literals
                .iter()
                .map(|(v, s)| (v.to_string(), s.to_string()))
                .collect(),
            enums: enums
                .iter()
                .map(|(s, vs)| (s.to_string(), vs.iter().map(|v| v.to_string()).collect()))
                .collect(),
        }
    }

    /// Every source an opt-out may name.
    fn sources(&self) -> BTreeSet<&str> {
        self.literals
            .values()
            .map(String::as_str)
            .chain(self.enums.iter().map(|(s, _)| s.as_str()))
            .collect()
    }
}

/// The facts of this repository: its schema and its plugins' manifests.
fn repo_facts() -> Facts {
    let dir = repo_root().join("server/services/schema");
    let files = load::load_dir(&dir).unwrap_or_else(|e| panic!("{e}"));
    let ir = ir::lower(&files).unwrap_or_else(|d| panic!("{d:?}"));
    let client: BTreeSet<&str> = ir
        .client_commands()
        .iter()
        .map(|(_, c)| c.name.as_str())
        .collect();
    let mut literals = BTreeMap::new();
    for name in validate::SERVER_COMMANDS {
        if !client.contains(name) {
            literals.insert(format!("/{name}"), "SERVER_COMMANDS".to_string());
        }
    }
    let mut enums = Vec::new();
    for s in &ir.services {
        for a in &s.actions {
            literals.insert(a.id.clone(), "ACTIONS".to_string());
        }
        for e in &s.enums {
            let values = e
                .values
                .iter()
                .filter(|v| v.n != 0)
                .map(|v| v.name.clone())
                .collect();
            enums.push((format!("enum {}.{}", s.key, e.name), values));
        }
    }
    for (plugin, name) in plugin_actions(&repo_root().join("plugins")) {
        literals.insert(format!("{plugin}.{name}"), format!("plugin {plugin}"));
    }
    Facts { literals, enums }
}

/// Every (plugin, action name) a manifest under `plugins` declares as
/// `[keys.<name>]`.
fn plugin_actions(plugins: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(plugins)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.join("plugin.toml").is_file())
        .collect();
    dirs.sort();
    for dir in dirs {
        let text = std::fs::read_to_string(dir.join("plugin.toml")).unwrap();
        let manifest: toml::Table =
            toml::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
        let plugin = match manifest.get("name").and_then(|n| n.as_str()) {
            Some(n) => n.to_string(),
            None => dir.file_name().unwrap().to_string_lossy().into_owned(),
        };
        if let Some(keys) = manifest.get("keys").and_then(|k| k.as_table()) {
            for name in keys.keys() {
                out.push((plugin.clone(), name.clone()));
            }
        }
    }
    out
}

// ---------------------------------------------------------------- the lexer

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Str(String),
    Id(String),
    P(char),
    /// A template literal, a regex literal or a number: never a name.
    Opaque,
}

/// Words after which a `/` starts a regex literal, not a division.
const EXPR_WORDS: &[&str] = &[
    "return",
    "typeof",
    "instanceof",
    "in",
    "of",
    "new",
    "delete",
    "void",
    "throw",
    "case",
    "do",
    "else",
    "yield",
    "await",
];

/// A source's tokens, each with its line.
type Toks = Vec<(Tok, usize)>;

/// A source's comments, each as (line, text).
type Comments = Vec<(usize, String)>;

/// The tokens of a JS or TS source, each with its line, and its comments
/// as (line, text). A template literal's text is skipped; the code in
/// each `${...}` follows its token, wrapped in `(` and `)`. A string ends
/// at its closing quote or, unterminated, at the end of the line (so JSX
/// text like `it's` costs one line).
struct Lexer {
    s: Vec<char>,
    i: usize,
    line: usize,
    comments: Vec<(usize, String)>,
}

impl Lexer {
    fn run(text: &str) -> (Toks, Comments) {
        let mut lx = Lexer {
            s: text.chars().collect(),
            i: 0,
            line: 1,
            comments: Vec::new(),
        };
        let toks = lx.lex(false);
        (toks, lx.comments)
    }

    fn at(&self, j: usize) -> char {
        self.s.get(j).copied().unwrap_or('\0')
    }

    fn lex(&mut self, nested: bool) -> Vec<(Tok, usize)> {
        let n = self.s.len();
        let mut toks: Vec<(Tok, usize)> = Vec::new();
        let mut depth = 0usize;
        while self.i < n {
            let c = self.s[self.i];
            if c == '\n' {
                self.line += 1;
                self.i += 1;
            } else if c.is_whitespace() || c == '\u{feff}' {
                self.i += 1;
            } else if c == '/' && self.at(self.i + 1) == '/' {
                let end = (self.i..n).find(|&j| self.s[j] == '\n').unwrap_or(n);
                let body: String = self.s[self.i + 2..end].iter().collect();
                self.comments.push((self.line, body));
                self.i = end;
            } else if c == '/' && self.at(self.i + 1) == '*' {
                let end = (self.i + 2..n.saturating_sub(1))
                    .find(|&j| self.s[j] == '*' && self.s[j + 1] == '/')
                    .unwrap_or(n);
                let body: String = self.s[self.i + 2..end.min(n)].iter().collect();
                for (k, part) in body.split('\n').enumerate() {
                    let part = part.trim_start_matches([' ', '\t', '*']).to_string();
                    self.comments.push((self.line + k, part));
                }
                self.line += body.matches('\n').count();
                self.i = (end + 2).min(n);
            } else if c == '"' || c == '\'' {
                let line = self.line;
                let s = self.string(c);
                toks.push((Tok::Str(s), line));
            } else if c == '`' {
                let line = self.line;
                toks.push((Tok::Opaque, line));
                let inner = self.template();
                toks.extend(inner);
            } else if c == '/' && regex_ok(&toks) {
                let line = self.line;
                self.regex();
                toks.push((Tok::Opaque, line));
            } else if c.is_alphabetic() || c == '_' || c == '$' {
                let mut j = self.i + 1;
                while j < n && (self.s[j].is_alphanumeric() || self.s[j] == '_' || self.s[j] == '$')
                {
                    j += 1;
                }
                toks.push((Tok::Id(self.s[self.i..j].iter().collect()), self.line));
                self.i = j;
            } else if c.is_ascii_digit() {
                let mut j = self.i + 1;
                while j < n && (self.s[j].is_alphanumeric() || self.s[j] == '_' || self.s[j] == '.')
                {
                    j += 1;
                }
                toks.push((Tok::Opaque, self.line));
                self.i = j;
            } else {
                if nested && c == '{' {
                    depth += 1;
                } else if nested && c == '}' {
                    if depth == 0 {
                        self.i += 1;
                        return toks;
                    }
                    depth -= 1;
                }
                toks.push((Tok::P(c), self.line));
                self.i += 1;
            }
        }
        toks
    }

    fn string(&mut self, quote: char) -> String {
        let n = self.s.len();
        self.i += 1;
        let mut out = String::new();
        while self.i < n {
            let c = self.s[self.i];
            if c == '\\' && self.i + 1 < n {
                let next = self.s[self.i + 1];
                if next == '\n' {
                    self.line += 1;
                } else {
                    out.push(next);
                }
                self.i += 2;
            } else if c == quote {
                self.i += 1;
                break;
            } else if c == '\n' {
                break;
            } else {
                out.push(c);
                self.i += 1;
            }
        }
        out
    }

    fn template(&mut self) -> Vec<(Tok, usize)> {
        let n = self.s.len();
        self.i += 1;
        let mut toks = Vec::new();
        while self.i < n {
            let c = self.s[self.i];
            if c == '\\' {
                if self.at(self.i + 1) == '\n' {
                    self.line += 1;
                }
                self.i += 2;
            } else if c == '`' {
                self.i += 1;
                break;
            } else if c == '$' && self.at(self.i + 1) == '{' {
                toks.push((Tok::P('('), self.line));
                self.i += 2;
                let inner = self.lex(true);
                toks.extend(inner);
                toks.push((Tok::P(')'), self.line));
            } else {
                if c == '\n' {
                    self.line += 1;
                }
                self.i += 1;
            }
        }
        toks
    }

    fn regex(&mut self) {
        let n = self.s.len();
        self.i += 1;
        let mut class = false;
        while self.i < n {
            let c = self.s[self.i];
            if c == '\\' {
                self.i += 2;
                continue;
            }
            if c == '\n' {
                return;
            }
            self.i += 1;
            if c == '[' {
                class = true;
            } else if c == ']' {
                class = false;
            } else if c == '/' && !class {
                break;
            }
        }
        while self.i < n && self.s[self.i].is_alphabetic() {
            self.i += 1;
        }
    }
}

/// Whether a `/` after `toks` starts a regex literal.
fn regex_ok(toks: &[(Tok, usize)]) -> bool {
    match toks.last() {
        None => true,
        Some((Tok::Id(w), _)) => EXPR_WORDS.contains(&w.as_str()),
        Some((Tok::P(c), _)) => !matches!(c, ')' | ']' | '}'),
        Some(_) => false,
    }
}

// ---------------------------------------------------------------- the check

/// One finding: (line, source, what).
type Finding = (usize, String, String);

/// What the check reports for one file's text: the findings no opt-out
/// covers, and the problems with its opt-outs as (line, message).
fn check(text: &str, facts: &Facts) -> (Vec<Finding>, Vec<(usize, String)>) {
    let (toks, comments) = Lexer::run(text);
    let mut found: Vec<Finding> = Vec::new();
    for (tok, line) in &toks {
        if let Tok::Str(s) = tok
            && let Some(source) = facts.literals.get(s)
        {
            found.push((*line, source.clone(), format!("\"{s}\"")));
        }
    }
    // Arrays: the direct string items of each `[...]`.
    let mut stack: Vec<(char, usize, Vec<String>)> = Vec::new();
    for (tok, line) in &toks {
        match tok {
            Tok::P(c @ ('(' | '[' | '{')) => stack.push((*c, *line, Vec::new())),
            Tok::P(')' | ']' | '}') => {
                let Some((open, at, items)) = stack.pop() else {
                    continue;
                };
                if open != '[' {
                    continue;
                }
                for (source, values) in &facts.enums {
                    let hit: BTreeSet<&str> = items
                        .iter()
                        .map(String::as_str)
                        .filter(|s| values.contains(*s))
                        .collect();
                    if hit.len() >= 3 {
                        let shown: Vec<String> = hit.iter().map(|v| format!("\"{v}\"")).collect();
                        found.push((at, source.clone(), format!("[{}]", shown.join(", "))));
                    }
                }
            }
            Tok::Str(s) => {
                if let Some((open, _, items)) = stack.last_mut()
                    && *open == '['
                {
                    items.push(s.clone());
                }
            }
            _ => {}
        }
    }
    found.sort();
    found.dedup();

    let sources = facts.sources();
    let mut problems = Vec::new();
    // (comment line, source, first and last line covered).
    let mut opted: Vec<(usize, String, usize, usize)> = Vec::new();
    for (line, body) in &comments {
        let Some(rest) = body.trim().strip_prefix(OPT_OUT) else {
            continue;
        };
        match opt_out_source(rest) {
            Some(source) if sources.contains(source.as_str()) => {
                let (from, to) = reach(&toks, *line);
                opted.push((*line, source, from, to));
            }
            Some(source) => problems.push((
                *line,
                format!("`{OPT_OUT} mirrors {source}` names no generated source"),
            )),
            None => problems.push((
                *line,
                format!(
                    "write `{OPT_OUT} mirrors <source>`: ACTIONS, SERVER_COMMANDS, plugin <name> \
                     or enum <service>.<Enum>"
                ),
            )),
        }
    }
    let covers = |(line, source, _): &Finding, (_, o, from, to): &(usize, String, usize, usize)| {
        source == o && (*from..=*to).contains(line)
    };
    for opt in &opted {
        if !found.iter().any(|f| covers(f, opt)) {
            let (line, source, _, _) = opt;
            problems.push((
                *line,
                format!("`{OPT_OUT} mirrors {source}` covers nothing here; delete it"),
            ));
        }
    }
    found.retain(|f| !opted.iter().any(|o| covers(f, o)));
    problems.sort();
    (found, problems)
}

/// The lines an opt-out comment on `line` covers, first and last: its own
/// line when a token shares it; else the next line with a token and, when
/// that line leaves a bracket open, every line up to the one that closes
/// it. Nothing (an empty range) when no code follows.
fn reach(toks: &[(Tok, usize)], line: usize) -> (usize, usize) {
    if toks.iter().any(|(_, l)| *l == line) {
        return (line, line);
    }
    let Some(first) = toks.iter().position(|(_, l)| *l > line) else {
        return (line + 1, line);
    };
    let start = toks[first].1;
    let mut end = start;
    let mut depth = 0i64;
    for (tok, l) in &toks[first..] {
        if *l > end && depth <= 0 {
            break;
        }
        end = *l;
        match tok {
            Tok::P('(' | '[' | '{') => depth += 1,
            Tok::P(')' | ']' | '}') => depth -= 1,
            _ => {}
        }
    }
    (start, end)
}

/// The source an opt-out comment's text (after `h7-lint:`) names, or
/// `None` when it is not `mirrors <source>`. Text after the source is
/// free.
fn opt_out_source(rest: &str) -> Option<String> {
    let mut words = rest.split_whitespace();
    if words.next()? != "mirrors" {
        return None;
    }
    let clean = |w: &str| w.trim_end_matches([':', ',', ';', '.']).to_string();
    let first = words.next()?;
    let source = match first {
        "enum" | "plugin" => format!("{first} {}", clean(words.next()?)),
        _ => clean(first),
    };
    Some(source)
}

/// The client files the lint reads, sorted: the scripts under
/// `clients/tui/src` and `sdk/ts/src`, but not `sdk/ts/src/gen`, test
/// folders or test files.
fn client_files(root: &Path) -> Vec<PathBuf> {
    let gen_dir = root.join("sdk/ts/src/gen");
    let mut out = Vec::new();
    for base in ["clients/tui/src", "sdk/ts/src"] {
        let walk = walkdir::WalkDir::new(root.join(base))
            .into_iter()
            .filter_entry(|e| {
                e.path() != gen_dir
                    && !matches!(
                        e.file_name().to_str(),
                        Some("node_modules" | "test" | "tests" | "__tests__")
                    )
            });
        for entry in walk {
            let path = entry.unwrap().into_path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let script = [".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs"]
                .iter()
                .any(|x| name.ends_with(x));
            let test = [".test.", "_test.", ".spec.", "_spec."]
                .iter()
                .any(|t| name.contains(t));
            if path.is_file() && script && !test {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

#[test]
fn clients_hard_code_only_client_facts() {
    let root = repo_root();
    let facts = repo_facts();
    let files = client_files(&root);
    assert!(
        files
            .iter()
            .any(|f| f.ends_with("clients/tui/src/state/app.ts")),
        "the TUI's sources were not found under {}",
        root.display()
    );
    let mut wrong = String::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        let (found, problems) = check(&text, &facts);
        for (line, source, what) in found {
            wrong.push_str(&format!("{}:{line}: {what} ({source})\n", file.display()));
        }
        for (line, message) in problems {
            wrong.push_str(&format!("{}:{line}: {message}\n", file.display()));
        }
    }
    assert!(
        wrong.is_empty(),
        "client code hard-codes names the schema owns (read them from @h7/client; \
         or, where a file mirrors the generated table on purpose, add \
         `// {OPT_OUT} mirrors <source>`):\n{wrong}"
    );
}

#[test]
fn the_facts_come_from_the_schema_and_the_plugins() {
    let facts = repo_facts();
    let source = |v: &str| facts.literals.get(v).map(String::as_str);
    assert_eq!(source("/model"), Some("SERVER_COMMANDS"));
    assert_eq!(source("actions.send"), Some("ACTIONS"));
    // The schema marks the client commands `client`: they are not facts.
    assert_eq!(source("/clear"), None);
    assert_eq!(source("/resume"), None);
    assert_eq!(source("/quit"), None);
    // Plugin action ids, from the manifests' [keys.<name>].
    for (plugin, name) in plugin_actions(&repo_root().join("plugins")) {
        let want = format!("plugin {plugin}");
        assert_eq!(source(&format!("{plugin}.{name}")), Some(want.as_str()));
    }
    let tool_kind = facts
        .enums
        .iter()
        .find(|(s, _)| s == "enum thread.ToolKind")
        .map(|(_, v)| v)
        .expect("thread.ToolKind is a schema enum");
    assert!(tool_kind.contains("run") && tool_kind.contains("edit"));
}

fn fixture_facts() -> Facts {
    Facts::new(
        &[
            ("/model", "SERVER_COMMANDS"),
            ("/help", "SERVER_COMMANDS"),
            ("actions.send", "ACTIONS"),
            ("actions.quit", "ACTIONS"),
            ("agents.threads", "plugin agents"),
        ],
        &[
            (
                "enum thread.ToolKind",
                &["run", "look", "edit", "create", "web", "mcp"],
            ),
            ("enum intents.Tone", &["normal", "ok", "warn", "error"]),
        ],
    )
}

/// (what, a client file, the findings as (line, source)).
type FactCase = (&'static str, &'static str, &'static [(usize, &'static str)]);

const CASES: &[FactCase] = &[
    (
        "a command and an action id are caught",
        "router.run(\"/model\")\nconst k = { \"actions.send\": [\"enter\"] }\n",
        &[(1, "SERVER_COMMANDS"), (2, "ACTIONS")],
    ),
    (
        "a plugin action id is caught",
        "if (id === 'agents.threads') open()\n",
        &[(1, "plugin agents")],
    ),
    (
        "a client command, a name without the slash and other text are not",
        "run(\"/clear\")\nconst name = \"model\"\nconst t = \"Send the message\"\n",
        &[],
    ),
    (
        "comments and template text are not read; a template's code is",
        "// \"/model\"\n/* \"actions.send\" */\nconst a = `/model ${pick(\"/help\")}`\n",
        &[(3, "SERVER_COMMANDS")],
    ),
    (
        "three values of one enum in an array are caught",
        "const KINDS = [\n  \"run\",\n  \"edit\",\n  \"look\",\n]\n",
        &[(1, "enum thread.ToolKind")],
    ),
    (
        "inside new Set too",
        "const T = new Set([\"normal\", \"ok\", \"warn\", \"error\"])\n",
        &[(1, "enum intents.Tone")],
    ),
    (
        "one common word is not, nor two values",
        "if (kind === \"run\") go()\nconst two = [\"run\", \"edit\"]\nconst one = [\"run\"]\n",
        &[],
    ),
    (
        "values of two enums do not add up",
        "const mixed = [\"run\", \"edit\", \"ok\", \"warn\"]\n",
        &[],
    ),
    (
        "a nested array counts its own items only",
        "const rows = [[\"run\", \"a\"], [\"edit\", \"b\"], [\"look\", \"c\"]]\n",
        &[],
    ),
    (
        "a regex literal and a division are not strings",
        "const re = /\"\\/model\"/\nconst half = total / 2 / \"x\".length\n",
        &[],
    ),
    (
        "an opt-out covers its source only",
        "// h7-lint: mirrors ACTIONS (the TUI's default keys)\nconst k = { \"actions.send\": 1, \"actions.quit\": 2 }\nrun(\"/help\")\n",
        &[(3, "SERVER_COMMANDS")],
    ),
    (
        "an opt-out covers the next statement, not the rest of the file",
        "// h7-lint: mirrors ACTIONS\nconst k = {\n  \"actions.send\": 1,\n}\nrun(\"actions.quit\")\n",
        &[(5, "ACTIONS")],
    ),
    (
        "an opt-out after code covers that line only",
        "const k = \"actions.send\" // h7-lint: mirrors ACTIONS\nrun(\"actions.quit\")\n",
        &[(2, "ACTIONS")],
    ),
    (
        "an enum opt-out names the enum",
        "/** h7-lint: mirrors enum thread.ToolKind: the tool colours */\nconst C = [\"run\", \"edit\", \"look\"]\n",
        &[],
    ),
];

#[test]
fn the_check_sees_client_facts_and_nothing_else() {
    let facts = fixture_facts();
    let mut wrong = String::new();
    for (what, text, want) in CASES {
        let (found, problems) = check(text, &facts);
        let got: Vec<(usize, &str)> = found.iter().map(|(l, s, _)| (*l, s.as_str())).collect();
        if got != *want || !problems.is_empty() {
            wrong.push_str(&format!(
                "{what}: want {want:?}, got {got:?}, problems {problems:?}\n"
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong}");
}

#[test]
fn a_bad_or_stale_opt_out_fails() {
    let facts = fixture_facts();
    // (a file, the lines of its opt-out problems).
    let cases: [(&str, &[usize]); 4] = [
        // Names no generated source.
        ("// h7-lint: mirrors NOTHING\nconst a = 1\n", &[1]),
        // Not `mirrors <source>`.
        ("// h7-lint: ignore this file\n", &[1]),
        // A real source, but nothing here to cover.
        ("const a = 1\n// h7-lint: mirrors enum intents.Tone\n", &[2]),
        // A plugin source that covers its finding.
        (
            "// h7-lint: mirrors plugin agents\nopen(\"agents.threads\")\n",
            &[],
        ),
    ];
    for (text, want) in cases {
        let (found, problems) = check(text, &facts);
        let lines: Vec<usize> = problems.iter().map(|(l, _)| *l).collect();
        assert_eq!(lines, want, "{text:?}: {problems:?}");
        assert!(found.is_empty(), "{text:?}: {found:?}");
    }
    // An opt-out whose finding is a statement further on covers nothing,
    // and the finding stands.
    let text = "// h7-lint: mirrors ACTIONS\nconst a = 1\nrun(\"actions.send\")\n";
    let (found, problems) = check(text, &facts);
    let lines: Vec<usize> = problems.iter().map(|(l, _)| *l).collect();
    assert_eq!(lines, [1], "{problems:?}");
    assert_eq!(found.len(), 1, "{found:?}");
}
