//! Formats generated Rust (syn + prettyplease), which also proves it parses.

use crate::error::GenError;

pub fn format_rust(src: &str) -> Result<String, GenError> {
    let file = syn::parse_file(src).map_err(|e| GenError::Rust(e.to_string()))?;
    Ok(prettyplease::unparse(&file))
}
