//! Reads a schema folder: every `*.toml` in it, sorted by file name.

use std::path::Path;

use crate::error::GenError;
use crate::model::SchemaFile;

pub fn load_dir(dir: &Path) -> Result<Vec<(String, SchemaFile)>, GenError> {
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
    paths
        .iter()
        .map(|p| {
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let text = std::fs::read_to_string(p).map_err(|source| GenError::Io {
                path: p.display().to_string(),
                source,
            })?;
            parse_str(&name, &text)
        })
        .collect()
}

pub fn parse_str(file: &str, text: &str) -> Result<(String, SchemaFile), GenError> {
    toml::from_str(text)
        .map(|f| (file.to_string(), f))
        .map_err(|source| GenError::Toml {
            file: file.to_string(),
            source,
        })
}
