//! Compiles the link-layer messages with protox (no system protoc).

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Model tests build with RUSTFLAGS="--cfg shuttle" (tests/shuttle_models.rs).
    println!("cargo::rustc-check-cfg=cfg(shuttle)");
    println!("cargo:rerun-if-changed=proto/h7/wire/v1/link.proto");
    let fds = protox::compile(["h7/wire/v1/link.proto"], ["proto"])?;
    prost_build::Config::new().bytes(["."]).compile_fds(fds)?;
    Ok(())
}
