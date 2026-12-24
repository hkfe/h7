//! `h7 plugin check [--fix] [dir...]` (spec §13.2): for each plugin folder
//! the manifest, layout, H7 lints and docs (`h7_manifest::check_dir`),
//! then, for a schema-3 plugin, the Luau tools:
//!
//! - types: `luau-lsp analyze` with H7's type bundle from `<home>/types`
//!   (`h7.d.luau` for `src/`, `h7-test.d.luau` for `tests/`) and the
//!   plugin's generated types (`<home>/types/plugins/<name>/*.d.luau`).
//!   A missing bundle is written from the binary first, as the server
//!   writes them at start. Requires are relative to the file, as H7 loads
//!   them ([`LSP_SETTINGS`]). luau-analyze cannot load definition files,
//!   so luau-lsp runs it;
//! - style: `stylua --check` with H7's `stylua.toml` (`--fix` formats
//!   first). A file with CRLF line endings (a Windows checkout) goes to
//!   StyLua on stdin with LF ones, and `--fix` keeps its CRLF: StyLua's
//!   `line_endings = "Unix"` would fail every line of it;
//! - lint: `selene` with H7's `selene.toml` (`selene-tests.toml` for
//!   tests), run from `<home>/tools`, where H7's `h7.yml` standard library
//!   is.
//!
//! The tools and configs are those `h7 plugin tools` installs into
//! `<home>/tools`: [`CHECK_TOOLS`], each the pinned version for this
//! platform, unchanged since its install. `h7 plugin check` installs them
//! itself on first use ([`Fetching`]: downloaded, and refused unless the
//! SHA-256 H7 pins matches), so a tool that is still missing could not be
//! installed, and its stage fails with an error saying why and how to
//! install it by hand. On a platform with no build of a tool, its stage is
//! skipped with a warning. `--no-fetch` downloads nothing ([`Installed`]):
//! a stage whose tool is not installed is skipped with a warning.
//!
//! Before the types stage the check writes the plugin's generated types
//! (its settings, stores and dependencies' exports) into
//! `<home>/types/plugins/<name>/`, where the types stage and editors read
//! them ([`Luau::generate`]).

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use h7_manifest::{Level, Problem};

/// The tools the check runs; the toolchain (M2.4) must install all of
/// them. luau-lsp is one: types needs `--definitions`, which luau-analyze
/// does not take.
pub(crate) const CHECK_TOOLS: [&str; 3] = ["luau-lsp", "stylua", "selene"];

/// luau-lsp's settings for the types stage, written to
/// `<home>/types/luau-lsp.json`: `require("./greet")` in `src/init.luau`
/// is `src/greet.luau`, as H7 loads it. luau-lsp 1.71 otherwise follows
/// Luau's newer rule for init files and looks next to the plugin folder;
/// its older `require.mode` setting no longer changes that.
pub(crate) const LSP_SETTINGS: &str =
    "{\n  \"luau-lsp.require.useOriginalRequireByStringSemantics\": true\n}\n";

/// Most lines of one tool's output kept as problems.
const MAX_LINES: usize = 200;

/// Finds and runs the Luau tools; tests use a fake.
pub(crate) trait Toolbox {
    /// The installed binary of `tool` (`luau-lsp`, `stylua`, `selene`).
    fn find(&self, tool: &str) -> Option<PathBuf>;
    /// Runs `program` in `cwd`: whether it succeeded, and its output
    /// (stdout, then stderr).
    fn run(&self, program: &Path, args: &[OsString], cwd: &Path) -> io::Result<(bool, String)>;
    /// Whether a missing tool or config fails the check: true when `find`
    /// installs what is missing, so only a failed install is left.
    fn missing_is_error(&self) -> bool;
    /// Why `tool` is missing, when `find` tried to install it and could
    /// not.
    fn why_missing(&self, tool: &str) -> Option<String> {
        let _ = tool;
        None
    }
    /// Called before the Luau stages of a plugin API v2 plugin: a
    /// toolbox that installs the tools writes H7's configs then.
    fn prepare(&self) {}
    /// [`Toolbox::run`] with `input` on the program's stdin: whether it
    /// succeeded, its stdout, and its stderr. A toolbox that cannot give
    /// input runs it without, and gives no stdout.
    fn run_input(
        &self,
        program: &Path,
        args: &[OsString],
        cwd: &Path,
        input: &[u8],
    ) -> io::Result<(bool, Vec<u8>, String)> {
        let _ = input;
        let (ok, text) = self.run(program, args, cwd)?;
        Ok((ok, Vec::new(), text))
    }
}

/// The tools `h7 plugin tools` installs into `<home>/tools`, as they are:
/// nothing is downloaded (`h7 plugin check --no-fetch`).
pub(crate) struct Installed {
    pub home: PathBuf,
}

impl Toolbox for Installed {
    /// The pinned build of `tool` for this platform, as `h7 plugin tools`
    /// installs it (`<home>/tools/<tool>-<version>-<platform>-<hash>/`),
    /// if it is there and unchanged since. Another version's folder (an
    /// older or newer pin, another platform's, one made by hand) is never
    /// run.
    fn find(&self, tool: &str) -> Option<PathBuf> {
        crate::toolchain::pinned().installed(&self.home, tool)
    }

    fn run(&self, program: &Path, args: &[OsString], cwd: &Path) -> io::Result<(bool, String)> {
        run_tool(program, args, cwd)
    }

    fn run_input(
        &self,
        program: &Path,
        args: &[OsString],
        cwd: &Path,
        input: &[u8],
    ) -> io::Result<(bool, Vec<u8>, String)> {
        run_tool_input(program, args, cwd, input)
    }

    /// Nothing was installed by the check, so a missing tool is the
    /// user's choice (`--no-fetch`): a warning.
    fn missing_is_error(&self) -> bool {
        false
    }
}

/// Installs a tool into a home: [`crate::toolchain::Toolchain::ensure`],
/// or a test's fake.
pub(crate) type Install = Box<dyn Fn(&Path, &str) -> Result<PathBuf, String> + Send + Sync>;

/// The pinned tools, installed into `<home>/tools` on first use: what
/// `h7 plugin check` runs (spec 13.3, decision D6). Each tool is installed
/// at most once per check, however many stages and folders need it; a
/// failed install is remembered, with why, for every stage that needs it.
pub(crate) struct Fetching {
    home: PathBuf,
    install: Install,
    /// Every tool the check runs has a build for this platform.
    ready: bool,
    found: Mutex<BTreeMap<String, Result<PathBuf, String>>>,
    configs: std::sync::Once,
}

impl Fetching {
    /// The pinned toolchain for `home`. Says on stderr when a tool is
    /// downloaded.
    pub(crate) fn new(home: &Path) -> Fetching {
        let chain = crate::toolchain::pinned();
        let ready = chain.check_ready(&crate::toolchain::platform()).is_ok();
        let install: Install = Box::new(move |home, tool| {
            if chain.installed(home, tool).is_none()
                && let Some(spec) = chain.tools.get(tool)
            {
                eprintln!(
                    "h7 plugin check: installing {tool} {} into {} (first use)",
                    spec.version,
                    home.join("tools").display()
                );
            }
            chain.ensure(home, tool)
        });
        Fetching::with(home, install, ready)
    }

    /// [`Fetching::new`] with `install` doing the installs.
    pub(crate) fn with(home: &Path, install: Install, ready: bool) -> Fetching {
        Fetching {
            home: home.to_path_buf(),
            install,
            ready,
            found: Mutex::new(BTreeMap::new()),
            configs: std::sync::Once::new(),
        }
    }

    fn found(&self, tool: &str) -> Result<PathBuf, String> {
        let mut found = self.found.lock().unwrap_or_else(|p| p.into_inner());
        (found.entry(tool.to_string()))
            .or_insert_with(|| (self.install)(&self.home, tool))
            .clone()
    }
}

impl Toolbox for Fetching {
    fn find(&self, tool: &str) -> Option<PathBuf> {
        self.found(tool).ok()
    }

    fn run(&self, program: &Path, args: &[OsString], cwd: &Path) -> io::Result<(bool, String)> {
        run_tool(program, args, cwd)
    }

    fn run_input(
        &self,
        program: &Path,
        args: &[OsString],
        cwd: &Path,
        input: &[u8],
    ) -> io::Result<(bool, Vec<u8>, String)> {
        run_tool_input(program, args, cwd, input)
    }

    /// An error, unless this platform has no build of a tool the check
    /// runs: nothing the user does would install it.
    fn missing_is_error(&self) -> bool {
        self.ready
    }

    fn why_missing(&self, tool: &str) -> Option<String> {
        self.found(tool).err()
    }

    /// Writes H7's configs into `<home>/tools`, once. A failure shows as
    /// the stages that need them saying they are missing.
    fn prepare(&self) {
        self.configs.call_once(|| {
            let _ = crate::toolchain::write_configs(&self.home);
        });
    }
}

/// Runs `program` in `cwd`: whether it succeeded, and its stdout then
/// stderr.
fn run_tool(program: &Path, args: &[OsString], cwd: &Path) -> io::Result<(bool, String)> {
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null());
    crate::pkg::no_window(&mut command);
    let done = command.output()?;
    let mut text = String::from_utf8_lossy(&done.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&done.stderr));
    Ok((done.status.success(), text))
}

/// [`run_tool`] with `input` on its stdin: whether it succeeded, its
/// stdout, and its stderr.
fn run_tool_input(
    program: &Path,
    args: &[OsString],
    cwd: &Path,
    input: &[u8],
) -> io::Result<(bool, Vec<u8>, String)> {
    use std::io::Write as _;
    use std::process::Stdio;
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::pkg::no_window(&mut command);
    let mut child = command.spawn()?;
    // Written from its own thread: a tool that answers before it has
    // read all of its input must not block on a full pipe.
    let writer = child.stdin.take().map(|mut stdin| {
        let input = input.to_vec();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        })
    });
    let done = child.wait_with_output()?;
    if let Some(writer) = writer {
        let _ = writer.join();
    }
    let text = String::from_utf8_lossy(&done.stderr).into_owned();
    Ok((done.status.success(), done.stdout, text))
}

/// What one plugin folder's check found.
pub(crate) struct Checked {
    pub problems: Vec<Problem>,
}

impl Checked {
    pub(crate) fn failed(&self) -> bool {
        self.problems.iter().any(|p| p.level == Level::Error)
    }
}

/// Checks the plugin folder `dir`. `home` holds the type bundles and the
/// tool configs.
pub(crate) fn check(dir: &Path, home: &Path, tools: &dyn Toolbox, fix: bool) -> Checked {
    let manifest = h7_manifest::parse_dir(dir).ok();
    let mut problems = Vec::new();
    // Formatting first, so the checks see the result.
    let mut formatted = Vec::new();
    if manifest.as_ref().is_some_and(|m| m.schema >= 3) {
        tools.prepare();
    }
    if let Some(m) = manifest.as_ref().filter(|m| fix && m.schema >= 3) {
        let mut luau = Luau::new(dir, home, tools, &m.name);
        luau.format();
        formatted = luau.out;
        problems.extend(formatted.iter().cloned());
    }
    problems.extend(h7_manifest::check_dir(dir));
    if let Some(m) = manifest.as_ref().filter(|m| m.schema >= 3) {
        let mut luau = Luau::new(dir, home, tools, &m.name);
        luau.configs();
        luau.generate();
        luau.types();
        luau.style();
        luau.lint();
        // What `--fix` already said (StyLua or its config missing) is
        // said once.
        problems.extend((luau.out.into_iter()).filter(|p| !formatted.contains(p)));
    }
    Checked { problems }
}

/// The Luau tools' stages for one schema-3 plugin.
struct Luau<'a> {
    dir: &'a Path,
    home: &'a Path,
    tools: &'a dyn Toolbox,
    name: &'a str,
    src: Vec<PathBuf>,
    tests: Vec<PathBuf>,
    out: Vec<Problem>,
}

impl<'a> Luau<'a> {
    fn new(dir: &'a Path, home: &'a Path, tools: &'a dyn Toolbox, name: &'a str) -> Luau<'a> {
        let dir_abs = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
        let src = luau_files(&dir_abs.join("src"), ".luau");
        let tests = luau_files(&dir_abs.join("tests"), ".spec.luau");
        Luau {
            dir,
            home,
            tools,
            name,
            src,
            tests,
            out: Vec::new(),
        }
    }

    fn warn(&mut self, code: &str, message: String) {
        self.out
            .push(Problem::core(self.name, code, message).with_level(Level::Warn));
    }

    /// A tool or config is missing: a warning, or an error when the
    /// toolbox says so.
    fn missing(&mut self, code: &str, message: String) {
        if self.tools.missing_is_error() {
            self.error(code, message);
        } else {
            self.warn(code, message);
        }
    }

    /// The tool's binary, or a problem saying its stage was skipped.
    fn tool(&mut self, code: &str, tool: &str) -> Option<PathBuf> {
        debug_assert!(CHECK_TOOLS.contains(&tool), "{tool} is not in CHECK_TOOLS");
        let found = self.tools.find(tool);
        if found.is_none() {
            let message = match self.tools.why_missing(tool) {
                Some(why) => format!(
                    "{tool} could not be installed into {} ({why}); run `h7 plugin tools` to try again, \
                     or `h7 plugin tools --offline <dir>` with its release archive on a machine without network",
                    self.home.join("tools").display()
                ),
                None => format!(
                    "skipped: {tool} is not installed in {}; `h7 plugin tools` installs it",
                    self.home.join("tools").display()
                ),
            };
            self.missing(code, message);
        }
        found
    }

    /// One of H7's configs in `<home>/tools`, or a problem.
    fn config(&mut self, code: &str, file: &str) -> Option<PathBuf> {
        let path = self.home.join("tools").join(file);
        if path.is_file() {
            return Some(path);
        }
        self.missing(
            code,
            format!(
                "skipped: {} is missing; `h7 plugin tools` writes it",
                path.display()
            ),
        );
        None
    }

    /// Runs a tool; its output lines become `code` errors when it fails.
    fn run(&mut self, code: &str, tool: &str, program: &Path, args: Vec<OsString>, cwd: &Path) {
        match self.tools.run(program, &args, cwd) {
            Ok((true, _)) => {}
            Ok((false, output)) => self.failed(code, tool, &output),
            Err(e) => self.error(code, format!("cannot run {}: {e}", program.display())),
        }
    }

    /// A tool failed: each line of its `output` is a `code` error.
    fn failed(&mut self, code: &str, tool: &str, output: &str) {
        let lines: Vec<String> = output
            .lines()
            .map(|l| self.shorten(l.trim_end()))
            // luau-lsp's log lines (`[INFO] Loading ...`) are not
            // problems; its `[ERROR]` lines are.
            .filter(|l| !l.trim().is_empty())
            .filter(|l| !l.starts_with("[INFO]") && !l.starts_with("[WARN]"))
            .collect();
        if lines.is_empty() {
            self.error(code, format!("{tool} failed and said nothing"));
        }
        let more = lines.len().saturating_sub(MAX_LINES);
        for line in lines.into_iter().take(MAX_LINES) {
            self.error(code, line);
        }
        if more > 0 {
            self.error(code, format!("... and {more} more lines from {tool}"));
        }
    }

    fn error(&mut self, code: &str, message: String) {
        self.out.push(Problem::core(self.name, code, message));
    }

    /// A tool's line with the plugin folder's path taken off its paths.
    fn shorten(&self, line: &str) -> String {
        let abs = std::path::absolute(self.dir).unwrap_or_else(|_| self.dir.to_path_buf());
        let mut prefix = abs.to_string_lossy().into_owned();
        prefix.push(std::path::MAIN_SEPARATOR);
        line.replace(&prefix, "")
    }

    /// A plugin's own `.stylua.toml` and `selene.toml` must match H7's
    /// (spec §13.1); line endings aside. Skipped when H7's copy is missing:
    /// the style and lint stages say so.
    fn configs(&mut self) {
        for (own, h7) in [
            (".stylua.toml", "stylua.toml"),
            ("selene.toml", "selene.toml"),
        ] {
            let path = self.dir.join(own);
            if !std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
                continue;
            }
            let Ok(want) = std::fs::read(self.home.join("tools").join(h7)) else {
                continue;
            };
            let got = std::fs::read(&path).unwrap_or_default();
            if crlf_to_lf(&got) != crlf_to_lf(&want) {
                self.error(
                    "layout",
                    format!(
                        "{own} differs from H7's {}; remove it or copy H7's",
                        self.home.join("tools").join(h7).display()
                    ),
                );
            }
        }
    }

    fn types(&mut self) {
        let Some(lsp) = self.tool("types", "luau-lsp") else {
            return;
        };
        let types = self.home.join("types");
        // The bundles are the binary's own: written here when one is
        // missing (a fresh home, registry CI), so the stage does not wait
        // for a server start. Present ones are left alone; the server keeps
        // them current.
        let missing = (crate::TYPE_BUNDLES.iter()).any(|(name, _)| !types.join(name).is_file());
        if missing && let Err(e) = crate::install_types(self.home) {
            self.error("types", format!("cannot write {}: {e}", types.display()));
            return;
        }
        let settings = types.join("luau-lsp.json");
        if std::fs::read(&settings).ok().as_deref() != Some(LSP_SETTINGS.as_bytes())
            && let Err(e) = std::fs::write(&settings, LSP_SETTINGS)
        {
            self.error("types", format!("cannot write {}: {e}", settings.display()));
            return;
        }
        let own: Vec<PathBuf> = luau_files(&types.join("plugins").join(self.name), ".d.luau");
        for (files, bundle) in [
            (self.src.clone(), "h7.d.luau"),
            (self.tests.clone(), "h7-test.d.luau"),
        ] {
            if files.is_empty() {
                continue;
            }
            let Some(bundle) = Some(types.join(bundle)).filter(|p| p.is_file()) else {
                self.missing(
                    "types",
                    format!("skipped: {} is missing", types.join(bundle).display()),
                );
                continue;
            };
            let mut args: Vec<OsString> = vec!["analyze".into(), "--platform=standard".into()];
            let mut arg = OsString::from("--settings=");
            arg.push(&settings);
            args.push(arg);
            args.push(definitions("h7", &bundle));
            for (i, path) in own.iter().enumerate() {
                args.push(definitions(&format!("h7_plugin{i}"), path));
            }
            args.extend(files.iter().map(|p| p.clone().into_os_string()));
            let dir = self.dir.to_path_buf();
            self.run("types", "luau-lsp", &lsp, args, &dir);
        }
    }

    /// Writes the plugin's generated types into
    /// `<home>/types/plugins/<name>/` (`h7_manifest::types_gen`): its
    /// settings' and stores' types, and `Exports_<dep>` for each
    /// dependency that has `[exports]`, read from `<home>/scripts/<dep>`
    /// or else from a folder of that name next to the plugin's (a checkout
    /// of the registry, where the plugins are side by side). The types
    /// stage and editors load them. Its warnings are problems.
    fn generate(&mut self) {
        let scripts = self.home.join("scripts");
        let beside = std::path::absolute(self.dir)
            .ok()
            .and_then(|d| d.parent().map(Path::to_path_buf));
        let find = |dep: &str| -> Option<PathBuf> {
            let plugin = |d: &PathBuf| d.join("plugin.toml").is_file();
            Some(scripts.join(dep))
                .filter(plugin)
                .or_else(|| beside.as_ref().map(|b| b.join(dep)).filter(plugin))
        };
        match h7_manifest::types_gen::generate_dir(self.home, self.dir, &find) {
            Ok((_, problems)) => self.out.extend(problems),
            Err(e) => self.error(
                "types",
                format!(
                    "cannot write its types into {}: {e}",
                    self.home.join("types").join("plugins").display()
                ),
            ),
        }
    }

    fn style(&mut self) {
        let Some(stylua) = self.tool("style", "stylua") else {
            return;
        };
        let Some(config) = self.config("style", "stylua.toml") else {
            return;
        };
        let (lf, crlf) = self.files_by_line_ending();
        let dir = self.dir.to_path_buf();
        if !lf.is_empty() {
            let mut args: Vec<OsString> = vec![
                "--check".into(),
                "--config-path".into(),
                config.clone().into(),
            ];
            args.extend(lf);
            self.run("style", "stylua", &stylua, args, &dir);
        }
        for (path, text) in crlf {
            let args = stdin_args(&["--check"], &config, &path);
            let input = crlf_to_lf(&text);
            match self.tools.run_input(&stylua, &args, &dir, &input) {
                Ok((true, _, _)) => {}
                Ok((false, stdout, stderr)) => {
                    let output = stdin_output(&stdout, &stderr, &path);
                    self.failed("style", "stylua", &output);
                }
                Err(e) => self.error("style", format!("cannot run {}: {e}", stylua.display())),
            }
        }
    }

    /// `--fix`: StyLua formats the files in place. A file with CRLF line
    /// endings is formatted with LF ones and written back with CRLF, so a
    /// checkout that turns LF into CRLF sees no change.
    fn format(&mut self) {
        let Some(stylua) = self.tool("style", "stylua") else {
            return;
        };
        let Some(config) = self.config("style", "stylua.toml") else {
            return;
        };
        let (lf, crlf) = self.files_by_line_ending();
        let dir = self.dir.to_path_buf();
        if !lf.is_empty() {
            let mut args: Vec<OsString> = vec!["--config-path".into(), config.clone().into()];
            args.extend(lf);
            self.run("style", "stylua", &stylua, args, &dir);
        }
        for (path, text) in crlf {
            let args = stdin_args(&[], &config, &path);
            let input = crlf_to_lf(&text);
            match self.tools.run_input(&stylua, &args, &dir, &input) {
                // No output is no formatted file: the file is left alone.
                Ok((true, stdout, _)) if !stdout.is_empty() => {
                    let formatted = lf_to_crlf(&stdout);
                    if formatted != text
                        && let Err(e) = std::fs::write(&path, &formatted)
                    {
                        self.error("style", format!("cannot write {}: {e}", path.display()));
                    }
                }
                Ok((true, _, _)) => {}
                Ok((false, stdout, stderr)) => {
                    let output = stdin_output(&stdout, &stderr, &path);
                    self.failed("style", "stylua", &output);
                }
                Err(e) => self.error("style", format!("cannot run {}: {e}", stylua.display())),
            }
        }
    }

    /// The files StyLua gets, split by line endings: those with none or
    /// only LF ones (as paths), and those with a CRLF one, with their
    /// bytes. A file that cannot be read goes with the first: StyLua
    /// says why.
    fn files_by_line_ending(&self) -> (Vec<OsString>, Vec<(PathBuf, Vec<u8>)>) {
        let mut lf = Vec::new();
        let mut crlf = Vec::new();
        for path in self.src.iter().chain(&self.tests) {
            match std::fs::read(path) {
                Ok(text) if text.windows(2).any(|w| w == b"\r\n") => {
                    crlf.push((path.clone(), text));
                }
                _ => lf.push(path.clone().into_os_string()),
            }
        }
        (lf, crlf)
    }

    fn lint(&mut self) {
        let Some(selene) = self.tool("lint", "selene") else {
            return;
        };
        let tools = self.home.join("tools");
        for (files, file) in [
            (self.src.clone(), "selene.toml"),
            (self.tests.clone(), "selene-tests.toml"),
        ] {
            if files.is_empty() {
                continue;
            }
            let Some(config) = self.config("lint", file) else {
                continue;
            };
            let mut args: Vec<OsString> = vec![
                "--config".into(),
                config.into(),
                "--display-style=quiet".into(),
                "--no-summary".into(),
            ];
            args.extend(files.iter().map(|p| p.clone().into_os_string()));
            self.run("lint", "selene", &selene, args, &tools);
        }
    }
}

/// StyLua's arguments to read a file from stdin: `flags`, H7's `config`,
/// and `path`, which StyLua names in what it says.
fn stdin_args(flags: &[&str], config: &Path, path: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = flags.iter().map(OsString::from).collect();
    args.extend([
        "--config-path".into(),
        config.as_os_str().to_owned(),
        "--stdin-filepath".into(),
        path.as_os_str().to_owned(),
        "-".into(),
    ]);
    args
}

/// What StyLua said about the file at `path` it read from stdin: it
/// names the file `stdin` in its diffs.
fn stdin_output(stdout: &[u8], stderr: &str, path: &Path) -> String {
    let said = format!("{}{stderr}", String::from_utf8_lossy(stdout));
    said.replace("Diff in stdin:", &format!("Diff in {}:", path.display()))
}

/// `bytes` with every LF line ending turned into CRLF (one that is CRLF
/// already stays).
fn lf_to_crlf(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + bytes.len() / 16);
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' && (i == 0 || bytes[i - 1] != b'\r') {
            out.push(b'\r');
        }
        out.push(b);
    }
    out
}

/// `bytes` with every CRLF line ending turned into LF.
fn crlf_to_lf(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    for (i, &b) in bytes.iter().enumerate() {
        if !(b == b'\r' && bytes.get(i + 1) == Some(&b'\n')) {
            out.push(b);
        }
    }
    out
}

/// `--definitions=@<name>=<path>`.
fn definitions(name: &str, path: &Path) -> OsString {
    let mut arg = OsString::from(format!("--definitions=@{name}="));
    arg.push(path);
    arg
}

/// The plain files in `dir` whose names end in `suffix`, sorted. Links,
/// and every file of a `dir` that is itself a link, are left out; the
/// layout check reports them.
fn luau_files(dir: &Path, suffix: &str) -> Vec<PathBuf> {
    if !std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(suffix))
        .filter(|e| std::fs::symlink_metadata(e.path()).is_ok_and(|m| m.is_file()))
        .map(|e| e.path())
        .collect();
    out.sort();
    out
}
