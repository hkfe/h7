//! `h7-manifest`: checks plugin folders and prints their manifests.
//!
//!     h7-manifest check <dir>...        problems, one per line; exit 1 on an error
//!     h7-manifest json <dir>            the canonical JSON of the manifest
//!     h7-manifest index-entry <dir>     the registry index's entry for it
//!     h7-manifest services              the keys a schema-1 plugin may declare, one a line
//!
//! The registry script (`devtools/scripts/registry.py`) runs it. It is the
//! 0.6 plugin host's manifest code (`h7_plugins_host::manifest`), the same
//! check `h7 plugin check` runs.

use std::path::Path;
use std::process::ExitCode;

use h7_plugins_host::manifest::{self, Severity, check_dir, index_entry, parse_dir, to_json};

const USAGE: &str = "usage: h7-manifest check <dir>... | json <dir> | index-entry <dir> | services";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.split_first() {
        Some((cmd, [])) if cmd == "services" => {
            for key in manifest::services::schema_1_keys() {
                println!("{key}");
            }
            ExitCode::SUCCESS
        }
        Some((cmd, dirs)) if cmd == "check" && !dirs.is_empty() => {
            let mut failed = false;
            for dir in dirs {
                let problems = check_dir(Path::new(dir));
                for p in &problems {
                    println!("{dir}: {p}");
                }
                failed |= problems.iter().any(|p| p.level == Severity::Error);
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
                        Ok(to_json(&m))
                    } else {
                        index_entry(&m)
                    };
                    match out {
                        Ok(out) => {
                            println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
                            ExitCode::SUCCESS
                        }
                        Err(e) => {
                            eprintln!("{dir}: {e}");
                            ExitCode::FAILURE
                        }
                    }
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
