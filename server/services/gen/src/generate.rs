//! Every output at once (the CLI), and `--check`: committed outputs must
//! match fresh ones, with nothing missing and nothing left over.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::build;
use crate::emit::rust::{self, RustOptions};
use crate::emit::{OutFile, dluau, docs, proto, ts};
use crate::error::GenError;
use crate::ir::Ir;
use crate::{errlock, lock};

#[derive(Debug, Clone)]
pub struct Options {
    pub schema: PathBuf,
    pub lock: PathBuf,
    pub out: PathBuf,
    pub write_lock: bool,
    pub check: bool,
    pub rust: RustOptions,
    /// `--errors-page <path>`: write only the errors page there (error
    /// codes spec 13), or with `check` compare it. Nothing goes to `out`.
    pub errors_page: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Written(usize),
    Current(usize),
}

/// The folders under `--out` the generator owns.
pub const OUTPUT_DIRS: &[&str] = &["proto", "luau", "ts", "docs", "rust"];

/// The folders, from the repository root, that hold only committed
/// generated files ([`crate::emit::committed`]).
pub const COMMITTED_DIRS: &[&str] = &["server/services/schema/gen", "devtools/docs/types/services"];

/// The folders, from the repository root, where committed generated files
/// sit beside hand-written ones. Only a file that starts with
/// [`docs::REFERENCE_MARK`] is the generator's, so only such a file can be
/// left over.
pub const SHARED_DIRS: &[&str] = &[docs::REFERENCE_DIR];

const USAGE: &str = "usage: h7-services-gen --schema <dir> --lock <file> (--out <dir> | --errors-page <file>) [--write-lock] [--check] [--no-luau]";

/// Every generated file, sorted by path.
pub fn outputs(ir: &Ir, rust_opts: &RustOptions) -> Result<Vec<OutFile>, GenError> {
    let mut files = proto::emit(ir);
    files.extend(dluau::emit(ir));
    files.extend(ts::emit(ir));
    files.extend(docs::emit(ir));
    files.push(OutFile {
        path: "rust/services.rs".to_string(),
        contents: rust::emit(ir, rust_opts)?,
    });
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

/// Writes every output under `opts.out`, or with `check` compares them.
pub fn run(opts: &Options) -> Result<Outcome, GenError> {
    if opts.write_lock && !opts.check {
        let ir = build::load_valid(&opts.schema)?;
        let old = lock::read(&opts.lock)?;
        let new = lock::check(&ir, &old).map_err(GenError::Schema)?;
        // Both locks are checked before either is written.
        let errors_path = errlock::beside(&opts.lock);
        let errors_old = errlock::read(&errors_path)?;
        // Only a lock on disk applies the prefix rule: the first one
        // grandfathers every code the schema declares today.
        let errors_new = match &errors_old {
            Some(old) => errlock::check(&ir, old, &errlock::release()),
            None => errlock::first(&ir, &errlock::release()),
        }
        .map_err(GenError::Schema)?;
        // A missing lock is written even when it would be empty, so the
        // first `--write-lock` always leaves one on disk.
        if new != old || !opts.lock.exists() {
            write(&opts.lock, &lock::render(&new)?)?;
        }
        if errors_old.as_ref() != Some(&errors_new) {
            write(&errors_path, &errlock::render(&errors_new))?;
        }
    }
    let ir = build::load_checked(&opts.schema, &opts.lock)?;
    if let Some(page) = &opts.errors_page {
        return errors_page(&ir, &opts.lock, page, opts.check);
    }
    let out = outputs(&ir, &opts.rust)?;
    if opts.check {
        let bad = stale(&opts.out, &out)?;
        return if bad.is_empty() {
            Ok(Outcome::Current(out.len()))
        } else {
            Err(GenError::Stale(bad))
        };
    }
    for f in &out {
        let path = opts.out.join(&f.path);
        // An unchanged file is left alone, so its mtime (and a checkout's
        // CRLF line endings) survive a rerun.
        if std::fs::read_to_string(&path).is_ok_and(|t| t.replace("\r\n", "\n") == f.contents) {
            continue;
        }
        write(&path, &f.contents)?;
    }
    Ok(Outcome::Written(out.len()))
}

/// The errors page alone: written to `path`, or with `check` compared with
/// the file there. The page reads `errors.lock` beside `fields_lock` for
/// the renamed and retired codes; a schema without one has none.
fn errors_page(ir: &Ir, fields_lock: &Path, path: &Path, check: bool) -> Result<Outcome, GenError> {
    let lock = errlock::read(&errlock::beside(fields_lock))?.unwrap_or_default();
    let page = docs::errors_page(ir, &lock);
    let have = std::fs::read_to_string(path);
    if check {
        let shown = path.display();
        return match have {
            Ok(text) if text.replace("\r\n", "\n") == page => Ok(Outcome::Current(1)),
            Ok(_) => Err(GenError::Stale(vec![format!("{shown} differs")])),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Err(GenError::Stale(vec![format!("{shown} is missing")]))
            }
            Err(e) => Err(GenError::Stale(vec![format!(
                "{shown} cannot be read: {e}"
            )])),
        };
    }
    // An unchanged page is left alone, as every other output is.
    if !have.is_ok_and(|t| t.replace("\r\n", "\n") == page) {
        write(path, &page)?;
    }
    Ok(Outcome::Written(1))
}

/// Every way the tree under `out` differs from `files`: "<path> differs",
/// "<path> is missing", "<path> cannot be read: <why>" or "<path> is not
/// generated any more".
pub fn stale(out: &Path, files: &[OutFile]) -> Result<Vec<String>, GenError> {
    stale_in(out, files, OUTPUT_DIRS, &[])
}

/// [`stale`] for the committed files ([`crate::emit::committed`]) under the
/// repository root `root`, so a stale `grants.json`, `gate_policy.json`,
/// `.d.luau` or reference page fails the freshness test.
pub fn stale_committed(root: &Path, files: &[OutFile]) -> Result<Vec<String>, GenError> {
    stale_in(root, files, COMMITTED_DIRS, SHARED_DIRS)
}

/// The generated files in [`COMMITTED_DIRS`] and [`SHARED_DIRS`] under
/// `root` that `files` no longer holds, by path from `root`.
pub fn leftovers(root: &Path, files: &[OutFile]) -> Result<Vec<String>, GenError> {
    let wanted: BTreeSet<&str> = files.iter().map(|f| f.path.as_str()).collect();
    let mut out = Vec::new();
    for rel in owned(root, COMMITTED_DIRS, SHARED_DIRS)? {
        if !wanted.contains(rel.as_str()) {
            out.push(rel);
        }
    }
    Ok(out)
}

/// Every file under `root` in `dirs`, and every generated one in `shared`,
/// by path from `root`.
fn owned(root: &Path, dirs: &[&str], shared: &[&str]) -> Result<Vec<String>, GenError> {
    let mut out = Vec::new();
    for dir in dirs {
        out.extend(walk(&root.join(dir), dir)?);
    }
    for dir in shared {
        for rel in walk(&root.join(dir), dir)? {
            if generated(&root.join(&rel)) {
                out.push(rel);
            }
        }
    }
    Ok(out)
}

/// Whether the file at `path` starts with the reference pages' header.
fn generated(path: &Path) -> bool {
    std::fs::read_to_string(path).is_ok_and(|t| t.starts_with(docs::REFERENCE_MARK))
}

fn stale_in(
    out: &Path,
    files: &[OutFile],
    dirs: &[&str],
    shared: &[&str],
) -> Result<Vec<String>, GenError> {
    let mut bad = Vec::new();
    for f in files {
        match std::fs::read_to_string(out.join(&f.path)) {
            Ok(text) if text.replace("\r\n", "\n") == f.contents => {}
            Ok(_) => bad.push(format!("{} differs", f.path)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                bad.push(format!("{} is missing", f.path))
            }
            Err(e) => bad.push(format!("{} cannot be read: {e}", f.path)),
        }
    }
    let wanted: BTreeSet<&str> = files.iter().map(|f| f.path.as_str()).collect();
    for rel in owned(out, dirs, shared)? {
        if !wanted.contains(rel.as_str()) {
            bad.push(format!("{rel} is not generated any more"));
        }
    }
    Ok(bad)
}

fn walk(dir: &Path, rel: &str) -> Result<Vec<String>, GenError> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(found);
    };
    let io = |source| GenError::Io {
        path: dir.display().to_string(),
        source,
    };
    for entry in entries {
        let entry = entry.map_err(io)?;
        let child = format!("{rel}/{}", entry.file_name().to_string_lossy());
        // `file_type` does not follow symlinks, so a link loop cannot recurse.
        if entry.file_type().map_err(io)?.is_dir() {
            found.extend(walk(&entry.path(), &child)?);
        } else {
            found.push(child);
        }
    }
    found.sort();
    Ok(found)
}

/// Writes `text` to `path` through a temporary file in the same folder and a
/// rename, so neither a concurrent reader (`--check`, an IDE, `include!`) nor
/// a crash ever sees a half-written file. That matters most for
/// `fields.lock`: cut off at a line break it still parses, and the numbers it
/// lost would be handed out again. An existing file keeps its permissions.
pub(crate) fn write(path: &Path, text: &str) -> Result<(), GenError> {
    use std::io::Write as _;
    let io = |source| GenError::Io {
        path: path.display().to_string(),
        source,
    };
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    std::fs::create_dir_all(parent).map_err(io)?;
    let perms = std::fs::metadata(path).ok().map(|m| m.permissions());
    let mut tmp = tempfile::Builder::new()
        .prefix(".h7-gen-")
        .tempfile_in(parent)
        .map_err(io)?;
    tmp.write_all(text.as_bytes()).map_err(io)?;
    match perms {
        Some(p) => tmp.as_file().set_permissions(p).map_err(io)?,
        None => default_permissions(tmp.as_file()).map_err(io)?,
    }
    tmp.as_file().sync_all().map_err(io)?;
    // `std::fs::rename`, not `persist`: on Windows it uses POSIX rename
    // semantics, so it replaces a file another process has open for reading
    // (`MoveFileEx`, which `persist` uses, fails with "Access is denied").
    // Dropping the path on failure removes the temporary file.
    let tmp = tmp.into_temp_path();
    std::fs::rename(&tmp, path).map_err(io)?;
    // Renamed away: nothing is left to delete.
    let _ = tmp.keep();
    Ok(())
}

/// A new file is `rw-r--r--` like one `std::fs::write` makes under the usual
/// umask, not the temporary file's private `rw-------`.
#[cfg(unix)]
fn default_permissions(f: &std::fs::File) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    f.set_permissions(std::fs::Permissions::from_mode(0o644))
}

#[cfg(not(unix))]
fn default_permissions(_f: &std::fs::File) -> std::io::Result<()> {
    Ok(())
}

/// Renders an error for the terminal: `error[<code>]: <message>`, then
/// `help: <next step>` when there is one. Multi-line messages (the stale
/// file list, the schema problems) keep their line breaks.
pub fn render_error(e: &GenError) -> String {
    let mut s = format!("error[{}]: {e}", e.code());
    if let Some(help) = miette::Diagnostic::help(e) {
        s = format!("{s}\nhelp: {help}");
    }
    s
}

/// Why the CLI arguments do not parse. Its text is the message to print;
/// every variant ends with (or is) the usage line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgsError {
    /// `--help`, or a required flag is missing.
    Usage,
    NeedsValue(&'static str),
    UnknownArgument(String),
    WriteLockAndCheck,
}

impl std::fmt::Display for ArgsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Usage => return f.write_str(USAGE),
            Self::NeedsValue(flag) => write!(f, "`{flag}` needs a value")?,
            Self::UnknownArgument(arg) => write!(f, "unknown argument `{arg}`")?,
            Self::WriteLockAndCheck => {
                f.write_str("`--write-lock` and `--check` cannot be combined")?;
            }
        }
        write!(f, "\n{USAGE}")
    }
}

impl std::error::Error for ArgsError {}

/// The value after `flag`; a missing value or another flag is an error.
fn value(
    args: &mut impl Iterator<Item = String>,
    flag: &'static str,
) -> Result<PathBuf, ArgsError> {
    match args.next() {
        Some(v) if !v.starts_with("--") => Ok(PathBuf::from(v)),
        _ => Err(ArgsError::NeedsValue(flag)),
    }
}

/// Parses the CLI arguments (without the program name). The error's text
/// is the message to print.
pub fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Options, ArgsError> {
    let (mut schema, mut lock, mut out, mut errors_page) = (None, None, None, None);
    let (mut write_lock, mut check, mut luau) = (false, false, true);
    let mut args = args.into_iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--schema" => schema = Some(value(&mut args, "--schema")?),
            "--lock" => lock = Some(value(&mut args, "--lock")?),
            "--out" => out = Some(value(&mut args, "--out")?),
            "--errors-page" => errors_page = Some(value(&mut args, "--errors-page")?),
            "--write-lock" => write_lock = true,
            "--check" => check = true,
            "--no-luau" => luau = false,
            "-h" | "--help" => return Err(ArgsError::Usage),
            other => return Err(ArgsError::UnknownArgument(other.to_string())),
        }
    }
    if write_lock && check {
        return Err(ArgsError::WriteLockAndCheck);
    }
    // With `--errors-page` nothing is written under `--out`, so it may be left out.
    let out = match (out, &errors_page) {
        (Some(out), _) => out,
        (None, Some(_)) => PathBuf::new(),
        (None, None) => return Err(ArgsError::Usage),
    };
    Ok(Options {
        schema: schema.ok_or(ArgsError::Usage)?,
        lock: lock.ok_or(ArgsError::Usage)?,
        out,
        write_lock,
        check,
        rust: RustOptions { luau, codes: false },
        errors_page,
    })
}
