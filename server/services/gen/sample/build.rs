//! Generates services.rs from the generator's sample schema.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let schema = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/sample");
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR")?);
    let opts = h7_services_gen::emit::rust::RustOptions {
        luau: true,
        codes: false,
    };
    h7_services_gen::build::rust(&schema, &schema.join("fields.lock"), &out, &opts)?;
    Ok(())
}
