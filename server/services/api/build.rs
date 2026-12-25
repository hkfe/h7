//! Generates services.rs and error_specs.rs from server/services/schema:
//! the only crate that does.

// h7-lint: allow(plain-error)
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let schema = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../schema");
    let lock = schema.join("fields.lock");
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR")?);
    let opts = h7_services_gen::emit::rust::RustOptions {
        luau: std::env::var_os("CARGO_FEATURE_LUAU").is_some(),
    };
    h7_services_gen::build::rust(&schema, &lock, &out, &opts)?;
    let ir = h7_services_gen::build::load_checked(&schema, &lock)?;
    std::fs::write(
        out.join("error_specs.rs"),
        h7_services_gen::emit::rust_registry::error_specs(&ir),
    )?;
    Ok(())
}
