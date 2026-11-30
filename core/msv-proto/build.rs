//! Generates Rust types from ../../proto with prost-build (needs `protoc` on PATH).

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../proto");
    let files = [
        root.join("msv/wire/v1/wire.proto"),
        root.join("msv/content/v1/content.proto"),
    ];
    for f in &files {
        println!("cargo:rerun-if-changed={}", f.display());
    }
    prost_build::Config::new().compile_protos(&files, &[root])?;
    Ok(())
}
