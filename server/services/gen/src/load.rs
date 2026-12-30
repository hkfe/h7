//! Reads a schema folder: every `*.toml` in it, then every `*.toml` in its
//! `local/` folder, each sorted by file name. A local file is named
//! `local/<file>`.

use std::path::{Path, PathBuf};

use crate::error::GenError;
use crate::model::SchemaFile;

/// The folder of runtime-local service files, inside the schema folder.
pub const LOCAL_DIR: &str = "local";

pub fn load_dir(dir: &Path) -> Result<Vec<(String, SchemaFile)>, GenError> {
    let mut out = Vec::new();
    for (prefix, folder) in [("", dir.to_path_buf()), ("local/", dir.join(LOCAL_DIR))] {
        // A schema without local services has no `local/` folder.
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
