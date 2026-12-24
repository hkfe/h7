//! `h7 plugin install` and `h7 plugin update`, and `/plugin install` and
//! `/plugin update` in the app: the package engine ([`super::engine`])
//! from the signed index, exactly as `/plugins` installs (spec 9.1). The
//! index's signature, then each build's hash, signature and tier are
//! checked against the keys this binary ships, and any failure refuses
//! the whole change (`h7/signature: ...`).
//!
//! When the signed index cannot be read (not published yet, offline, a
//! folder that is not one), nothing is installed: H7 never falls back to
//! unsigned files. A default plugin the user removed comes back from this
//! binary, which needs no index.
//!
//!     h7 plugin install <name>... [--yes] [--registry PATH|URL]
//!     h7 plugin update [name...] [--yes] [--registry PATH|URL]
//!
//! `--registry` reads the signed index (`index.json`, `index.json.sig`
//! and `builds/`) from a folder or a URL instead of h7.adam.lol: a mirror.
//! It is checked against the same keys.

use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use super::Output;
use super::engine::{self, Engine, Folder, Source, Web};
use super::job::Job;
use super::keys::Keys;
use super::prompt::Prompt;
use crate::seed;

pub const USAGE: &str = "usage: h7 plugin install <name>... [--yes] [--registry PATH|URL]\n       \
                         h7 plugin update [name...] [--yes] [--registry PATH|URL]";

/// What the user said, or could not say, to an install prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
    /// No one can be asked (no terminal, the app's `/plugin`).
    CannotAsk,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    Install,
    Update,
}

/// An `install` or `update` command line.
#[derive(Debug, PartialEq, Eq)]
pub struct Request {
    pub verb: Verb,
    pub names: Vec<String>,
    /// Allow what the prompt asks without asking.
    pub yes: bool,
    /// `--registry`: where the signed index is instead of h7.adam.lol.
    pub registry: Option<String>,
}

/// Reads `words` (`install x --yes`; options may come anywhere). None:
/// the command is neither `install` nor `update`.
pub fn parse(words: &[String]) -> Option<Result<Request, String>> {
    let mut verb = None;
    let mut names = Vec::new();
    let mut yes = false;
    let mut registry = None;
    let mut words = words.iter();
    let mut problem = None;
    while let Some(word) = words.next() {
        match word.as_str() {
            "--yes" | "-y" => yes = true,
            "--registry" => match words.next() {
                Some(r) => registry = Some(r.clone()),
                None => problem = problem.or(Some(USAGE.to_string())),
            },
            w if w.starts_with("--registry=") => registry = Some(w["--registry=".len()..].into()),
            "--ref" => {
                words.next();
                problem = problem.or(Some(
                    "--ref is not for install or update: they read the signed index, which has no branches"
                        .to_string(),
                ));
            }
            w if w.starts_with("--ref=") => {
                problem = problem.or(Some(
                    "--ref is not for install or update: they read the signed index, which has no branches"
                        .to_string(),
                ));
            }
            "--force" => {
                problem = problem.or(Some(
                    "--force is not for install or update: H7 does not replace a plugin you edited \
                     (h7 plugin remove <name> --force removes it, then install it again)"
                        .to_string(),
                ));
            }
            w if w.starts_with('-') => problem = problem.or(Some(USAGE.to_string())),
            w if verb.is_none() => {
                verb = Some(match w {
                    "install" => Verb::Install,
                    "update" => Verb::Update,
                    _ => return None,
                });
            }
            w => names.push(w.to_string()),
        }
    }
    let verb = verb?;
    if let Some(problem) = problem {
        return Some(Err(problem));
    }
    if verb == Verb::Install && names.is_empty() {
        return Some(Err(USAGE.to_string()));
    }
    if let Some(bad) = names.iter().find(|n| !h7_manifest::valid_name(n)) {
        return Some(Err(format!("{bad} is not a plugin name")));
    }
    Some(Ok(Request {
        verb,
        names,
        yes,
        registry,
    }))
}

/// Where the signed index is: `registry` (a folder, or an http(s) URL),
/// else h7.adam.lol.
pub fn source(registry: Option<&str>) -> Box<dyn Source> {
    match registry {
        Some(url) if url.starts_with("https://") || url.starts_with("http://") => {
            let base = match url.ends_with('/') {
                true => url.to_string(),
                false => format!("{url}/"),
            };
            Box::new(Web(base))
        }
        Some(dir) => Box::new(Folder(PathBuf::from(dir))),
        None => Box::new(Web(engine::INDEX_URL.into())),
    }
}

/// Runs `request` with `engine`. `ask` is called for a prompt that needs a
/// yes, unless the request says `--yes`.
pub fn run(engine: &Engine, request: &Request, ask: &mut dyn FnMut(&Prompt) -> Answer) -> Output {
    let mut lines = Vec::new();
    let result = run_inner(engine, request, ask, &mut lines);
    let failed = match result {
        Ok(()) => false,
        Err(e) => {
            lines.push(format!("error: {e}"));
            true
        }
    };
    Output { lines, failed }
}

fn run_inner(
    engine: &Engine,
    request: &Request,
    ask: &mut dyn FnMut(&Prompt) -> Answer,
    lines: &mut Vec<String>,
) -> Result<(), String> {
    let mut names = request.names.clone();
    if request.verb == Verb::Install {
        // A default the user removed comes back as this H7 ships it: it
        // is in this binary, so it needs no index.
        let restore: Vec<String> = (names.iter())
            .filter(|n| removed_default(&engine.home, n))
            .cloned()
            .collect();
        if !restore.is_empty() {
            lines.extend(seed::reset(&engine.home, &restore, false).map_err(|e| e.to_string())?);
            names.retain(|n| !restore.contains(n));
            if names.is_empty() {
                return Ok(());
            }
        }
    }
    engine.index().map_err(|e| unavailable(&e))?;
    if request.verb == Verb::Update && names.is_empty() {
        let found = engine.updates().map_err(|e| unavailable(&e))?;
        if found.is_empty() {
            lines.push("every plugin from the registry is up to date".into());
            return Ok(());
        }
        names = found.into_iter().map(|(name, _, _)| name).collect();
    }
    for name in &names {
        let job = Job::new(name.clone());
        let prompt = match request.verb {
            Verb::Install => engine.install_prompt(name),
            Verb::Update => engine.update_prompt(name),
        };
        let Some(prompt) = prompt.map_err(|e| nothing(&e, request.verb))? else {
            lines.push(match request.verb {
                Verb::Install => format!("{name} is already installed"),
                Verb::Update => format!("{name} is up to date"),
            });
            continue;
        };
        if prompt.needed && !request.yes {
            match ask(&prompt) {
                Answer::Yes => {}
                Answer::No => {
                    return Err(format!(
                        "{}: you did not allow it",
                        nothing_was(request.verb)
                    ));
                }
                Answer::CannotAsk => {
                    let verb = verb_word(request.verb);
                    return Err(format!(
                        "{name} asks for permissions that need your yes, and nothing here can ask you; \
                         {}: run `h7 plugin {verb} {name}` in a terminal to see what it asks, \
                         or add --yes to allow it",
                        nothing_was(request.verb)
                    ));
                }
            }
        }
        let done = match request.verb {
            Verb::Install => engine.install_asked(name, &prompt, &job),
            Verb::Update => engine.update_asked(name, &prompt, &job),
        };
        lines.extend(done.map_err(|e| nothing(&e, request.verb))?);
    }
    Ok(())
}

fn verb_word(verb: Verb) -> &'static str {
    match verb {
        Verb::Install => "install",
        Verb::Update => "update",
    }
}

fn nothing_was(verb: Verb) -> &'static str {
    match verb {
        Verb::Install => "nothing was installed",
        Verb::Update => "nothing was updated",
    }
}

/// `e`, saying that nothing changed unless it already does.
fn nothing(e: &str, verb: Verb) -> String {
    if e.contains("nothing was") {
        e.to_string()
    } else {
        format!("{e}; {}", nothing_was(verb))
    }
}

/// Why the index could not be used. A refused signature says so; any
/// other failure (not published, offline, a folder without one) says
/// that H7 installs only from the signed index.
fn unavailable(e: &str) -> String {
    if e.starts_with("h7/signature") {
        return format!("{e}; nothing was changed");
    }
    format!(
        "the signed plugin index is not available ({e}). \
         H7 installs and updates registry plugins only from the signed index, \
         so nothing was changed; try again later"
    )
}

/// Whether `name` is a default this H7 ships that is not installed now.
fn removed_default(home: &Path, name: &str) -> bool {
    if !seed::DEFAULTS.iter().any(|d| d.name == name) {
        return false;
    }
    let in_lock = seed::read_lock(home).is_ok_and(|l| l.plugins.contains_key(name));
    !(in_lock && seed::plugins_dir(home).join(name).exists())
}

/// `h7-server plugin install|update ...` (`h7 plugin install` and
/// `update`), asking on this terminal.
pub(crate) fn command(words: &[String]) -> ExitCode {
    let request = match parse(words) {
        Some(Ok(request)) => request,
        Some(Err(problem)) => {
            eprintln!("{problem}");
            return ExitCode::from(2);
        }
        None => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let home = match h7_protocol::transport::canonical_home(&h7_protocol::transport::resolve_home())
    {
        Ok(home) => home,
        Err(e) => {
            eprintln!("h7-server: cannot use the H7 home: {e}");
            return ExitCode::FAILURE;
        }
    };
    // A home H7 never ran in gets its default plugins first, as at a
    // server start.
    if let Err(e) = seed::seed(&home) {
        eprintln!("h7-server: the default plugins could not be seeded: {e}");
    }
    let keys = match Keys::embedded() {
        Ok(keys) => keys,
        Err(e) => {
            eprintln!("h7-server: {e}");
            return ExitCode::FAILURE;
        }
    };
    let engine = Engine::new(&home, source(request.registry.as_deref()), keys);
    let out = run(&engine, &request, &mut ask_terminal);
    for line in &out.lines {
        if out.failed && line.starts_with("error: ") {
            eprintln!("{line}");
        } else {
            println!("{line}");
        }
    }
    match out.failed {
        true => ExitCode::FAILURE,
        false => ExitCode::SUCCESS,
    }
}

/// Shows `prompt` on this terminal and reads y/N.
fn ask_terminal(prompt: &Prompt) -> Answer {
    if !io::stdin().is_terminal() {
        return Answer::CannotAsk;
    }
    let mut out = io::stdout().lock();
    // The last line is the TUI card's keys; this asks y/N instead.
    for line in prompt.text(false).lines() {
        if !line.trim_start().starts_with("[enter]") {
            let _ = writeln!(out, "{line}");
        }
    }
    let _ = write!(out, "Allow? [y/N] ");
    let _ = out.flush();
    let mut answer = String::new();
    if io::stdin().lock().read_line(&mut answer).is_err() {
        return Answer::No;
    }
    match answer.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => Answer::Yes,
        _ => Answer::No,
    }
}

/// `/plugin install|update` in the app: no terminal to ask in, so a
/// change that needs a yes is refused unless `--yes` was given.
pub fn run_in_app(home: &Path, request: &Request) -> Output {
    let keys = match Keys::embedded() {
        Ok(keys) => keys,
        Err(e) => return Output::failed(format!("error: {e}")),
    };
    let engine = Engine::new(home, source(request.registry.as_deref()), keys);
    run(&engine, request, &mut |_| Answer::CannotAsk)
}

#[cfg(test)]
mod tests;
