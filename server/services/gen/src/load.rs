//! Reads a schema folder: every `*.toml` in it, then every `*.toml` in its
//! `local/` folder and in its `errors/` folder, each sorted by file name. A
//! local file is named `local/<file>`, an area file `errors/<file>`.

use std::path::{Path, PathBuf};

use crate::error::GenError;
use crate::model::SchemaFile;

/// The folder of runtime-local service files, inside the schema folder.
pub const LOCAL_DIR: &str = "local";

/// The folder of area files: error codes that belong to no service (error
/// codes spec 7.1), inside the schema folder.
pub const ERRORS_DIR: &str = "errors";

pub fn load_dir(dir: &Path) -> Result<Vec<(String, SchemaFile)>, GenError> {
    let mut out = Vec::new();
    let folders = [
        (String::new(), dir.to_path_buf()),
        (format!("{LOCAL_DIR}/"), dir.join(LOCAL_DIR)),
        (format!("{ERRORS_DIR}/"), dir.join(ERRORS_DIR)),
    ];
    for (prefix, folder) in folders {
        // A schema without local services or area files has no such folder.
        if !prefix.is_empty() && !folder.is_dir() {
            continue;
        }
        for p in toml_files(&folder)? {
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let text = std::fs::read_to_string(&p).map_err(|source| GenError::Io {
                path: p.display().to_string(),
                source,
            })?;
            out.push(parse_str(&format!("{prefix}{name}"), &text)?);
        }
    }
    Ok(out)
}

fn toml_files(dir: &Path) -> Result<Vec<PathBuf>, GenError> {
    let io = |source| GenError::Io {
        path: dir.display().to_string(),
        source,
    };
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(io)? {
        let path = entry.map_err(io)?.path();
        // `is_file` follows links and skips folders named `x.toml`.
        if path.extension().is_some_and(|x| x == "toml") && path.is_file() {
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}

pub fn parse_str(file: &str, text: &str) -> Result<(String, SchemaFile), GenError> {
    toml::from_str(text)
        .map(|f| (file.to_string(), f))
        .map_err(|source| GenError::Toml {
            file: file.to_string(),
            source,
        })
}
