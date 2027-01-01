//! `h7-server plugin new <name>`: a plugin folder in the fixed layout
//! (spec 13.1) that this H7 starts and `plugin check --strict` passes. It
//! is plugin API 3 (`schema = 4`) and declares only services the 0.6
//! server has: a command `/<name>` (`Input`) that raises a notice
//! (`Notices`). For editors it writes `.luaurc`, luau-lsp settings
//! (`.vscode/settings.json`) and the types they point at
//! (`types/`, see [`super::types`]).

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use h7_plugins_host::manifest;

use super::PluginCmdError;
use super::migrate::API3_SINCE;

/// Creates the plugin `name` in `parent/name`, which must not exist or be
/// empty.
pub fn create(name: &str, parent: &Path) -> Result<PathBuf, PluginCmdError> {
    if !manifest::valid_name(name) {
        return Err(PluginCmdError::BadName { name: name.into() });
    }
    let target = parent.join(name);
    let taken = || PluginCmdError::Taken {
        target: target.clone(),
    };
    match fs::symlink_metadata(&target) {
        Ok(meta) if !meta.is_dir() || meta.file_type().is_symlink() => return Err(taken()),
        Ok(_) => {
            // On a case-insensitive disk `Foo` would pass for `foo`.
            let listed = fs::read_dir(parent)
                .map_err(|e| PluginCmdError::read(parent, e))?
                .flatten()
                .any(|e| e.file_name() == name);
            let empty = fs::read_dir(&target)
                .map_err(|e| PluginCmdError::read(&target, e))?
                .next()
                .is_none();
            if !listed || !empty {
                return Err(taken());
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(PluginCmdError::read(&target, e)),
    }
    for (rel, text) in files(name) {
        let path = rel.split('/').fold(target.clone(), |p, part| p.join(part));
        write_new(&path, text.as_bytes()).map_err(|e| PluginCmdError::write(&path, e))?;
    }
    let m = manifest::parse_dir(&target).map_err(|problems| PluginCmdError::Problems {
        dir: target.clone(),
        problems: problems.iter().map(ToString::to_string).collect(),
    })?;
    let api = super::types::shipped();
    super::types::write(&target, &m, api.as_deref())?;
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
pub fn files(name: &str) -> Vec<(String, String)> {
    vec![
        ("plugin.toml".into(), manifest_text(name)),
        ("src/init.luau".into(), init(name)),
        ("src/greet.luau".into(), GREET.into()),
        (format!("tests/{name}.spec.luau"), SPEC.into()),
        ("README.md".into(), readme(name)),
        ("CHANGELOG.md".into(), CHANGELOG.into()),
        (".luaurc".into(), LUAURC.into()),
        (".vscode/settings.json".into(), EDITOR.into()),
        (".gitignore".into(), "/out\n/types/\n".into()),
    ]
}

fn manifest_text(name: &str) -> String {
    format!(
        "schema = 4\nname = \"{name}\"\nversion = \"0.1.0\"\n\
         description = \"Says hello: a plugin made by h7-server plugin new\"\n\n\
         [h7]\nmin = \"{API3_SINCE}\"\n\n\
         [services]\ninput = \"^3.0\"\n\
         notices = {{ version = \"^1.0\", scopes = [\"raise\"], why = \"says hello in a notice\" }}\n\n\
         [load]\non = [\"command:{name}\"]\n\n\
         [commands.{name}]\ndescription = \"Says hello\"\n"
    )
}

fn init(name: &str) -> String {
    format!(
        "--!strict\n-- {name}: says hello. Edit it, then run `h7-server plugin check`.\n\n\
         local Input = h7:GetService(\"Input\")\nlocal Notices = h7:GetService(\"Notices\")\n\
         local Greet = require(\"./greet\")\n\n\
         Input:Command(\"{name}\", function(inv)\n\
         \tNotices:Raise(\"info\", \"{name}/hello\", Greet.line(\"Hello\", inv.Args or \"\"), \"\")\n\
         end)\n"
    )
}

const GREET: &str = "--!strict\n-- The greeting, kept apart from H7's services so a test can call it.\n\n\
local Greet = {}\n\n\
function Greet.line(word: string, who: string): string\n\
\tif who == \"\" then\n\t\treturn `{word}!`\n\tend\n\treturn `{word}, {who}!`\nend\n\n\
return Greet\n";

const SPEC: &str = "--!strict\nlocal Greet = require(\"../src/greet\")\n\n\
describe(\"Greet.line\", function()\n\
\tit(\"greets someone by name\", function()\n\
\t\texpect(Greet.line(\"Hello\", \"Ada\")):toBe(\"Hello, Ada!\")\n\
\tend)\n\n\
\tit(\"greets with no name\", function()\n\
\t\texpect(Greet.line(\"Hi\", \"\")):toBe(\"Hi!\")\n\
\tend)\n\
end)\n";

fn readme(name: &str) -> String {
    format!(
        "# {name}\n\nSays hello. Made by `h7-server plugin new`: change it to do what you need.\n\
         `h7-server plugin types` writes the Luau types editors read into `types/`.\n\n\
         ## Commands\n\n- `/{name} [name]` says hello in a notice, to someone if named.\n"
    )
}

const CHANGELOG: &str = "# Changelog\n\n## 0.1.0\n\n- First version.\n";

const LUAURC: &str = "{\n  \"languageMode\": \"strict\"\n}\n";

/// luau-lsp's settings: H7's shipped types and the plugin's own, both in
/// `types/`, which `plugin types` and `plugin check` write.
const EDITOR: &str = "{\n  \"luau-lsp.types.definitionFiles\": [\"types/h7.d.luau\", \"types/plugin.d.luau\"],\n  \
\"luau-lsp.require.mode\": \"relativeToFile\",\n  \
\"luau-lsp.require.useOriginalRequireByStringSemantics\": true,\n  \
\"luau-lsp.platform.type\": \"standard\"\n}\n";
