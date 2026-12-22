fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=recording.proto");
    println!("cargo::metadata=proto_dir={}", env!("CARGO_MANIFEST_DIR"));
    let descriptor = protox::compile(["recording.proto"], ["."])?;
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo build directory"));
    use protox::prost::Message;
    std::fs::write(out.join("recording.bin"), descriptor.encode_to_vec())?;
    prost_build::Config::new()
        .boxed(".verlet.v1.Frame.body.start")
        .boxed(".verlet.v1.Event.body.write")
        .compile_fds(descriptor)?;
    Ok(())
}
