//! `h7 plugin new <name> [--with ui,storage]`: a plugin folder in the
//! fixed layout (spec §13.1, §13.3) that `h7 plugin check` passes.
//!
//! It always has a command `/<name>`, an action `greet` and a setting
//! `greeting`; `--with` adds a status bar segment (`ui`) or a store
//! (`storage`). `tools` (an agent tool) is refused while H7 does not serve
//! the Tools service: the manifest parser refuses `[tools]`, so the plugin
//! would fail the check. Editors get `.luaurc` and
//! `.vscode/settings.json`, which point luau-lsp at `<home>/types`.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// What `--with` adds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Features {
    pub ui: bool,
    pub tools: bool,
    pub storage: bool,
}

impl Features {
    /// `--with ui,storage`, in any order; repeats are fine. `tools` is
    /// refused until H7 serves the Tools service.
    pub(crate) fn parse(list: &str) -> Result<Features, String> {
        let mut f = Features::default();
        for word in list.split(',').map(str::trim).filter(|w| !w.is_empty()) {
            match word {
                "ui" => f.ui = true,
                "tools" => return Err(TOOLS_NOT_SERVED.to_string()),
                "storage" => f.storage = true,
                _ => return Err(format!("--with takes ui and storage, not {word:?}")),
            }
        }
        Ok(f)
    }
}

/// Why `--with tools` is refused.
const TOOLS_NOT_SERVED: &str = "--with tools: the Tools service is not available in this version of H7, \
     which does not serve plugin tools to the agent yet; use --with ui,storage";

/// A 1x1 PNG: the placeholder screenshot a plugin with UI needs to pass
/// the check. `h7 plugin play --record` makes a real one.
const PLACEHOLDER_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x60, 0x60, 0x60, 0xf8,
    0x0f, 0x00, 0x01, 0x04, 0x01, 0x00, 0x5f, 0xe5, 0xc3, 0x4b, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

/// Creates the plugin `name` in `parent/name`, which must not exist or be
/// empty. `home` is the H7 home the editor settings point at.
pub(crate) fn create(
    name: &str,
    parent: &Path,
    features: Features,
    home: &Path,
) -> Result<PathBuf, String> {
    if !h7_manifest::valid_name(name) {
        return Err(format!(
            "{name:?} is not a plugin name: start with a lowercase letter and use at most 40 \
             lowercase letters, digits and dashes (not a name H7 keeps, nor a Windows device name)"
        ));
    }
    let target = parent.join(name);
    match fs::symlink_metadata(&target) {
        Ok(meta) if !meta.is_dir() || meta.file_type().is_symlink() => {
            return Err(format!("{} exists and is not a folder", target.display()));
        }
        Ok(_) => {
            // On a case-insensitive disk `Foo` would pass for `foo`.
            let listed = fs::read_dir(parent)
                .map_err(|e| format!("cannot read {}: {e}", parent.display()))?
                .flatten()
                .any(|e| e.file_name() == name);
            if !listed {
                return Err(format!("{} exists with a different case", target.display()));
            }
            let empty = fs::read_dir(&target)
                .map_err(|e| format!("cannot read {}: {e}", target.display()))?
                .next()
                .is_none();
            if !empty {
                return Err(format!("{} is not empty", target.display()));
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("cannot use {}: {e}", target.display())),
    }
    for (rel, bytes) in files(name, features, home) {
        let path = rel.split('/').fold(target.clone(), |p, part| p.join(part));
        write_new(&path, &bytes).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }
    Ok(target)
}

/// Writes a new file, never over one that is there.
fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(bytes)
}

/// The plugin's files, by path relative to its folder (`/` separated).
pub(crate) fn files(name: &str, f: Features, home: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out: Vec<(String, Vec<u8>)> = vec![
        ("plugin.toml".into(), manifest(name, f).into()),
        ("src/init.luau".into(), init(name, f).into()),
        ("src/greet.luau".into(), GREET.into()),
        (format!("tests/{name}.spec.luau"), spec(name).into()),
        ("README.md".into(), readme(name, f).into()),
        ("CHANGELOG.md".into(), CHANGELOG.into()),
        (".luaurc".into(), LUAURC.into()),
        (".gitignore".into(), "/out\n".into()),
        (".vscode/settings.json".into(), vscode(home).into()),
    ];
    if f.ui {
        out.push(("assets/screenshot.png".into(), PLACEHOLDER_PNG.to_vec()));
    }
    out
}

fn manifest(name: &str, f: Features) -> String {
    let mut s = format!(
        "schema = 3\nname = \"{name}\"\nversion = \"0.1.0\"\n\
         description = \"Says hello: a plugin made by h7 plugin new\"\n\n[services]\n\
         input = \"^2.0\"\nsettings = \"^2.0\"\nlog = \"^2.0\"\n"
    );
    for (on, service) in [(f.ui, "ui"), (f.tools, "tools"), (f.storage, "storage")] {
        if on {
            s.push_str(&format!("{service} = \"^2.0\"\n"));
        }
    }
    if f.ui {
        // The status bar segment shows from the start.
        s.push_str("\n[load]\neager = true\n");
    } else {
        let tool = if f.tools { ", \"tool:hello\"" } else { "" };
        s.push_str(&format!(
            "\n[load]\non = [\"command:{name}\", \"key:{name}.greet\"{tool}]\n"
        ));
    }
    s.push_str(&format!(
        "\n[commands.{name}]\ndescription = \"Says hello\"\n\n\
         [keys.greet]\nkeys = [\"<leader>h\"]\ndescription = \"Says hello\"\n"
    ));
    if f.tools {
        s.push_str("\n[tools.hello]\ndescription = \"Says hello to someone\"\nread_only = true\n");
    }
    s.push_str(
        "\n[settings.greeting]\ntype = \"string\"\ndefault = \"Hello\"\ntitle = \"Greeting\"\n\
         help = \"The word the plugin greets with.\"\n",
    );
    if f.storage {
        s.push_str(
            "\n[storage.stores.counts]\nscope = \"global\"\nversion = 1\nrecord = true\n\
             schema = { greeted = \"number\" }\n",
        );
    }
    s
}

fn init(name: &str, f: Features) -> String {
    let mut s = format!(
        "--!strict\n-- {name}: says hello. Edit it, then run `h7 plugin check` and `h7 plugin test`.\n\n\
         local Input = h7:GetService(\"Input\")\nlocal Settings = h7:GetService(\"Settings\")\n\
         local Log = h7:GetService(\"Log\")\n"
    );
    if f.ui {
        s.push_str("local UI = h7:GetService(\"UI\")\n");
    }
    if f.tools {
        s.push_str("local Tools = h7:GetService(\"Tools\")\n");
    }
    if f.storage {
        s.push_str("local Storage = h7:GetService(\"Storage\")\n");
    }
    s.push_str(
        "local Greet = require(\"./greet\")\n\nlocal greeting = Settings:String(\"greeting\")\n",
    );
    if f.storage {
        s.push_str(
            "\ntype Counts = { greeted: number }\n\
             local counts = Storage:GetRecord<<Counts>>(\"counts\")\n",
        );
    }
    s.push_str("\nlocal function hello(inv: Invocation)\n");
    s.push_str("\tLog:Info(Greet.line(greeting:Get(), inv.Args))\n");
    if f.storage {
        s.push_str(
            "\tcounts:Update(\"\", function(old: Counts?): Counts?\n\
             \t\treturn { greeted = (if old then old.greeted else 0) + 1 }\n\
             \tend)\n",
        );
    }
    s.push_str("end\n\n");
    // One field per line: on one line a long name goes past StyLua's 120
    // columns, and StyLua keeps a table broken over lines as it is.
    s.push_str(&format!(
        "Input:Command({{\n\tName = \"{name}\",\n\tDescription = \"Says hello\",\n\
         \tArgs = \"[name]\",\n\tRun = hello,\n}})\n\
         Input:Map({{\n\tAction = \"greet\",\n\tKeys = \"<leader>h\",\n\
         \tDesc = \"Says hello\",\n\tRun = hello,\n}})\n"
    ));
    if f.ui {
        s.push_str(
            "\nUI:Segment({\n\tId = \"greeting\",\n\tBar = \"status\",\n\
             \tRender = function(): Rendered\n\
             \t\treturn UI.Text({ Text = greeting:Get(), Color = \"accent\" })\n\
             \tend,\n})\n",
        );
    }
    if f.tools {
        s.push_str(
            "\nTools:Register({\n\tName = \"hello\",\n\
             \tHandler = function(input: any): ToolOutput\n\
             \t\treturn { Text = Greet.line(greeting:Get(), input.name or \"\") }\n\
             \tend,\n})\n",
        );
    }
    s
}

const GREET: &str = "--!strict\n-- The greeting, kept apart from H7's services so a test can call it.\n\n\
local Greet = {}\n\n\
function Greet.line(word: string, who: string): string\n\
\tif who == \"\" then\n\t\treturn `{word}!`\n\tend\n\treturn `{word}, {who}!`\nend\n\n\
return Greet\n";

fn spec(name: &str) -> String {
    format!(
        "--!strict\nlocal Greet = require(\"../src/greet\")\n\n\
         describe(\"Greet.line\", function()\n\
         \tit(\"greets someone by name\", function()\n\
         \t\texpect(Greet.line(\"Hello\", \"Ada\")):toBe(\"Hello, Ada!\")\n\
         \tend)\n\n\
         \tit(\"greets with no name\", function()\n\
         \t\texpect(Greet.line(\"Hi\", \"\")):toBe(\"Hi!\")\n\
         \tend)\n\
         end)\n\n\
         describe(\"{name}\", function()\n\
         \tit(\"logs the greeting for /{name}\", function()\n\
         \t\tlocal h = H7Test.new()\n\
         \t\th:Start()\n\
         \t\th:Window():Command(\"/{name} Ada\")\n\
         \t\texpect(h.Logs):toContain(\"info: Hello, Ada!\")\n\
         \tend)\n\
         end)\n"
    )
}

fn readme(name: &str, f: Features) -> String {
    let mut s = format!(
        "# {name}\n\nSays hello. Made by `h7 plugin new`: change it to do what you need.\n\n\
         ## Commands\n\n- `/{name} [name]` says hello, to someone if named.\n\n\
         ## Keys\n\n- `greet` (`<leader>h`) says hello. Remap it as `{name}.greet` under `[keys]` in \
         config.toml.\n\n## Settings\n\n- `greeting` (default `Hello`): the word it greets with.\n"
    );
    if f.tools {
        s.push_str("\n## Tools\n\n- `hello`: the agent can ask it to greet someone.\n");
    }
    if f.storage {
        s.push_str("\n## Storage\n\n- `counts`: how many times it said hello.\n");
    }
    if f.ui {
        s.push_str(
            "\n## Screenshots\n\n`assets/screenshot.png` is a placeholder: replace it with a screenshot \
             of the plugin in `h7 plugin play`, taken by hand.\n",
        );
    }
    s
}

const CHANGELOG: &str = "# Changelog\n\n## 0.1.0\n\n- First version.\n";

const LUAURC: &str = "{\n  \"languageMode\": \"strict\"\n}\n";

/// luau-lsp's settings for VS Code: H7's test bundle from `<home>/types`.
/// It is the main bundle plus the test harness, so it alone covers both
/// `src/` and `tests/`; loading `h7.d.luau` too would declare every class
/// twice.
fn vscode(home: &Path) -> String {
    let types = home.join("types");
    let settings = serde_json::json!({
        "luau-lsp.types.definitionFiles": [
            types.join("h7-test.d.luau").to_string_lossy(),
        ],
        "luau-lsp.require.mode": "relativeToFile",
        // luau-lsp 1.71 reads `./x` in an init file as next to its folder
        // unless told otherwise; H7 loads it next to the file.
        "luau-lsp.require.useOriginalRequireByStringSemantics": true,
    });
    let mut text = serde_json::to_string_pretty(&settings).unwrap_or_default();
    text.push('\n');
    text
}
