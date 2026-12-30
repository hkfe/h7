//! Generates services.rs from server/services/schema: the only crate that
//! does. Every error code's spec is in `h7_errors::BUILTIN`, which the
//! generator writes into `h7-errors` (error codes spec 7.3).

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let schema = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../schema");
    let lock = schema.join("fields.lock");
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR")?);
    let opts = h7_services_gen::emit::rust::RustOptions {
        luau: std::env::var_os("CARGO_FEATURE_LUAU").is_some(),
        // The typed errors name each code by its `h7_errors::codes` constant.
        codes: true,
    };
    h7_services_gen::build::rust(&schema, &lock, &out, &opts)?;
    Ok(())
}
