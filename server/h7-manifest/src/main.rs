//! `h7-manifest`: checks plugin folders and prints their manifests.
//!
//!     h7-manifest check <dir>...        problems, one per line; exit 1 on an error
//!     h7-manifest json <dir>            the canonical JSON of the manifest
//!     h7-manifest index-entry <dir>     the registry index's entry for it
//!
//! The registry script (`scripts/registry.py`) and `h7 plugin check` run it.

use std::path::Path;
use std::process::ExitCode;

use h7_manifest::{Level, Manifest, Problem, index_entry, lazy_lasting, parse_dir, to_json};

const USAGE: &str = "usage: h7-manifest check <dir>... | json <dir> | index-entry <dir>";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.split_first() {
        Some((cmd, dirs)) if cmd == "check" && !dirs.is_empty() => {
            let mut failed = false;
            for dir in dirs {
                let problems = check(Path::new(dir));
                for p in &problems {
                    println!("{dir}: {p}");
                }
                failed |= problems.iter().any(|p| p.level == Level::Error);
            }
            if failed {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
        Some((cmd, [dir])) if cmd == "json" || cmd == "index-entry" => {
            match parse_dir(Path::new(dir)) {
                Ok(m) => {
                    let out = if cmd == "json" {
                        to_json(&m)
                    } else {
                        index_entry(&m)
                    };
                    println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
                    ExitCode::SUCCESS
                }
                Err(problems) => {
                    for p in &problems {
                        eprintln!("{dir}: {p}");
                    }
                    ExitCode::FAILURE
                }
            }
        }
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

/// Every problem of a plugin folder: its manifest, its name against the
/// folder's, and the lasting calls a lazy plugin may not make.
fn check(dir: &Path) -> Vec<Problem> {
    let m: Manifest = match parse_dir(dir) {
        Ok(m) => m,
        Err(problems) => return problems,
    };
    let mut out = m.warnings.clone();
    let folder = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !folder.is_empty() && folder != m.name {
        out.push(
            Problem::core(
                &m.name,
                "manifest_invalid",
                format!(
                    "the folder is {folder:?} but the manifest's name is {:?}",
                    m.name
                ),
            )
            .with_key(vec!["name".into()]),
        );
    }
    if m.load.lazy {
        let init = dir.join("init.luau");
        let code = std::fs::read_to_string(&init).unwrap_or_default();
        for (line, call) in lazy_lasting(&code) {
            let mut p = Problem::core(
                &m.name,
                "lazy_lasting",
                format!("a lazy plugin calls {call} when it loads"),
            );
            p.at = Some((init.to_string_lossy().into_owned(), line, 1));
            out.push(p);
        }
    }
    out
}
