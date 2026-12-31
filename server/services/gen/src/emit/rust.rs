//! `services.rs`: prost types compiled in-process from the emitted `.proto`
//! (protox + prost-build, no system protoc), then the rt, registry, errors,
//! service and Luau modules, formatted with prettyplease.

use std::path::Path;

use prost_types::FileDescriptorSet;

use crate::emit::{HEADER_LINE, proto, rust_ident, rust_luau, rust_registry, rust_traits};
use crate::error::GenError;
use crate::fmt::format_rust;
use crate::ir::{Ir, Message};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RustOptions {
    /// Include the Luau v2 bindings (the crate then needs mlua).
    pub luau: bool,
    /// Name each typed error's code by its `h7_errors::codes` constant (the
    /// crate then needs h7-errors). Only the real schema has them.
    pub codes: bool,
}

pub fn emit(ir: &Ir, opts: &RustOptions) -> Result<String, GenError> {
    // The registry's GRANTS holds the local services too.
    let full = ir;
    // Local services are not on the wire.
    let ir = &ir.wire();
    let (_dir, fds) = compile(ir)?;
    let mut src = String::from(
        "#[allow(dead_code, clippy::all, clippy::pedantic, missing_docs, unused_qualifications, unused_imports)]\npub mod pb {\n    //! Protobuf types, one module per package (`h7.svc.<key>`).\n",
    );
    src.push_str(&format!(
        "    /// The encoded FileDescriptorSet of every generated .proto, for reflection\n    /// (canonical JSON, `h7 wire dump`).\n    pub static DESCRIPTORS: &[u8] = &{:?};\n",
        encode_descriptors(fds.clone())
    ));
    for (key, code) in prost_from(ir, fds)? {
        src.push_str(&format!("    pub mod {key} {{\n{code}\n    }}\n"));
    }
    src.push_str("}\n");
    src.push_str(&rust_registry::emit_with(full, opts.codes));
    src.push_str(&rust_traits::emit(ir));
    if opts.luau {
        src.push_str(&rust_luau::emit(ir));
    }
    let body = format_rust(&src)?;
    Ok(format!("// {HEADER_LINE}\n{body}"))
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> GenError {
    let path = path.display().to_string();
    move |source| GenError::Io { path, source }
}

/// Writes the emitted `.proto` files into a temporary folder; returns it and their relative names.
fn write_protos(ir: &Ir) -> Result<(tempfile::TempDir, Vec<String>), GenError> {
    let dir = tempfile::tempdir().map_err(|source| GenError::Io {
        path: "a temporary folder".to_string(),
        source,
    })?;
    let mut names = Vec::new();
    for f in proto::emit(ir) {
        let rel = f.path.strip_prefix("proto/").unwrap_or(&f.path).to_string();
        let path = dir.path().join(&rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(io(parent))?;
        }
        std::fs::write(&path, &f.contents).map_err(io(&path))?;
        names.push(rel);
    }
    Ok((dir, names))
}

/// Compiles the emitted `.proto` files in-process. The returned folder holds
/// them and must outlive any use of their paths.
fn compile(ir: &Ir) -> Result<(tempfile::TempDir, FileDescriptorSet), GenError> {
    let (dir, names) = write_protos(ir)?;
    let fds = protox::compile(&names, [dir.path()]).map_err(|e| GenError::Proto(e.to_string()))?;
    Ok((dir, fds))
}

/// Source info (comments, spans) is dropped: reflection does not need it,
/// and comment-only schema edits then leave `DESCRIPTORS` unchanged.
fn encode_descriptors(mut fds: FileDescriptorSet) -> Vec<u8> {
    for f in &mut fds.file {
        f.source_code_info = None;
    }
    prost::Message::encode_to_vec(&fds)
}

/// The encoded `FileDescriptorSet` of every emitted `.proto`, without source info.
pub fn descriptor_set(ir: &Ir) -> Result<Vec<u8>, GenError> {
    // Local services are not on the wire.
    let ir = &ir.wire();
    let (_dir, fds) = compile(ir)?;
    Ok(encode_descriptors(fds))
}

/// The prost code of each package, as (key, code): `common` first, then each
/// service. A message with a secret field gets a hand-written `Debug` that
/// prints the secret as `<redacted>` (spec 8: secrets never reach a log).
pub fn prost_modules(ir: &Ir) -> Result<Vec<(String, String)>, GenError> {
    // Local services are not on the wire.
    let ir = &ir.wire();
    let (_dir, fds) = compile(ir)?;
    prost_from(ir, fds)
}

fn prost_from(ir: &Ir, fds: FileDescriptorSet) -> Result<Vec<(String, String)>, GenError> {
    let out = tempfile::tempdir().map_err(|source| GenError::Io {
        path: "a temporary folder".to_string(),
        source,
    })?;
    let secret: Vec<&Message> = ir
        .services
        .iter()
        .flat_map(|s| &s.messages)
        .filter(|m| m.fields.iter().any(|f| f.secret))
        .collect();
    prost_build::Config::new()
        .out_dir(out.path())
        .btree_map(["."])
        // Boxed, so a failed call stays small (clippy's result_large_err).
        .boxed([".h7.svc.common.ServiceError.problem"])
        .skip_debug(secret.iter().map(|m| format!(".{}", m.full)))
        .compile_fds(fds)
        .map_err(|e| GenError::Proto(e.to_string()))?;
    let mut mods = Vec::new();
    let services = ir.services.iter().map(|s| (s.key.as_str(), Some(s)));
    for (key, service) in std::iter::once(("common", None)).chain(services) {
        let path = out.path().join(format!("h7.svc.{key}.rs"));
        let mut code = match std::fs::read_to_string(&path) {
            Ok(code) => code,
            // prost-build writes no file for a package without messages or enums.
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    && service.is_none_or(|s| s.messages.is_empty() && s.enums.is_empty()) =>
            {
                String::new()
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(GenError::Proto(format!(
                    "prost wrote no module for h7.svc.{key}"
                )));
            }
            Err(e) => return Err(io(&path)(e)),
        };
        for m in service.iter().flat_map(|s| &s.messages) {
            if m.fields.iter().any(|f| f.secret) {
                redacted_debug(&mut code, m);
            }
        }
        mods.push((key.to_string(), code));
    }
    Ok(mods)
}

/// `Debug` for a message prost was told not to derive it for: every field
/// as usual, secret ones as `<redacted>`.
fn redacted_debug(o: &mut String, m: &Message) {
    o.push_str(&format!(
        "impl ::core::fmt::Debug for {} {{\n    fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {{\n        f.debug_struct({:?})",
        m.name, m.name
    ));
    for field in &m.fields {
        if field.secret {
            o.push_str(&format!(
                "\n            .field({:?}, &\"<redacted>\")",
                field.name
            ));
        } else {
            o.push_str(&format!(
                "\n            .field({:?}, &self.{})",
                field.name,
                rust_ident(&field.name)
            ));
        }
    }
    o.push_str("\n            .finish()\n    }\n}\n");
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn ir_of(body: &str) -> Ir {
        let text = format!(
            "[service]\nname = \"Tee\"\nkey = \"tee\"\nversion = \"1.0.0\"\ndoc = \"t\"\n{body}"
        );
        let file = crate::load::parse_str("tee.toml", &text).unwrap();
        crate::ir::lower(&[file]).unwrap()
    }

    /// prost-build skips only a package with nothing in it. If it skips one
    /// that has messages or enums, that is an error, never an empty module.
    #[test]
    fn a_package_prost_skipped_with_content_is_an_error() {
        let empty = ir_of("");
        for body in [
            "[types.X]\nfields = { a = { n = 1, type = \"string\" } }\n",
            "[enums.E]\nvalues = { a = 1 }\n",
        ] {
            let (_dir, fds) = compile(&empty).unwrap();
            match prost_from(&ir_of(body), fds) {
                Err(GenError::Proto(m)) => assert!(m.contains("h7.svc.tee"), "{m}"),
                other => panic!("{body}: {other:?}"),
            }
        }
    }
}
