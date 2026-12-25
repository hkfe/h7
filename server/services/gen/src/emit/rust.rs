//! `services.rs`: prost types compiled in-process from the emitted `.proto`
//! (protox + prost-build, no system protoc), then the rt, registry, errors,
//! service and Luau modules, formatted with prettyplease.

use std::path::Path;

use crate::emit::{HEADER_LINE, proto, rust_luau, rust_registry, rust_traits};
use crate::error::GenError;
use crate::fmt::format_rust;
use crate::ir::Ir;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RustOptions {
    /// Include the Luau v2 bindings (the crate then needs mlua).
    pub luau: bool,
}

pub fn emit(ir: &Ir, opts: &RustOptions) -> Result<String, GenError> {
    let mut src = String::from(
        "#[allow(dead_code, clippy::all, clippy::pedantic, missing_docs, unused_qualifications, unused_imports)]\npub mod pb {\n    //! Protobuf types, one module per package (`h7.svc.<key>`).\n",
    );
    src.push_str(&format!(
        "    /// The encoded FileDescriptorSet of every generated .proto, for reflection\n    /// (canonical JSON, `h7 wire dump`).\n    pub static DESCRIPTORS: &[u8] = &{:?};\n",
        descriptor_set(ir)?
    ));
    for (key, code) in prost_modules(ir)? {
        src.push_str(&format!("    pub mod {key} {{\n{code}\n    }}\n"));
    }
    src.push_str("}\n");
    src.push_str(&rust_registry::emit(ir));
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

/// The encoded `FileDescriptorSet` of every emitted `.proto`. Source info
/// (comments, spans) is dropped: reflection does not need it, and comment-only
/// schema edits then leave `DESCRIPTORS` unchanged.
pub fn descriptor_set(ir: &Ir) -> Result<Vec<u8>, GenError> {
    let (dir, names) = write_protos(ir)?;
    let mut fds =
        protox::compile(&names, [dir.path()]).map_err(|e| GenError::Proto(e.to_string()))?;
    for f in &mut fds.file {
        f.source_code_info = None;
    }
    Ok(prost::Message::encode_to_vec(&fds))
}

pub fn prost_modules(ir: &Ir) -> Result<Vec<(String, String)>, GenError> {
    let (dir, names) = write_protos(ir)?;
    let fds = protox::compile(&names, [dir.path()]).map_err(|e| GenError::Proto(e.to_string()))?;
    let out = dir.path().join("rust");
    std::fs::create_dir_all(&out).map_err(io(&out))?;
    prost_build::Config::new()
        .out_dir(&out)
        .btree_map(["."])
        .compile_fds(fds)
        .map_err(|e| GenError::Proto(e.to_string()))?;
    let mut mods = Vec::new();
    for key in std::iter::once("common").chain(ir.services.iter().map(|s| s.key.as_str())) {
        let path = out.join(format!("h7.svc.{key}.rs"));
        let code = match std::fs::read_to_string(&path) {
            Ok(code) => code,
            // prost-build writes no file for a package without messages or enums.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(io(&path)(e)),
        };
        mods.push((key.to_string(), code));
    }
    Ok(mods)
}
