fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=recording.proto");
    println!("cargo:rerun-if-changed=session.proto");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo build directory"));

    // The session schema imports the recording messages and reuses their Rust types.
    let session = protox::compile(["session.proto"], ["."])?;
    prost_build::Config::new()
        .extern_path(".verlet.v1", "crate::pb")
        // A status is the largest reply. Keep the rarely read block out of
        // every message that can hold one.
        .boxed(".verlet.session.v1.SessionStatus.observations")
        .compile_fds(session)?;

    // A recording embeds this descriptor. Compile it without the session
    // schema so its bytes depend on recording.proto alone.
    let recording = protox::compile(["recording.proto"], ["."])?;
    use protox::prost::Message;
    std::fs::write(out.join("recording.bin"), recording.encode_to_vec())?;
    prost_build::Config::new()
        .boxed(".verlet.v1.Frame.body.start")
        .boxed(".verlet.v1.Event.body.trigger")
        .boxed(".verlet.v1.Event.body.write")
        .boxed(".verlet.v1.Event.body.diagnostic")
        .compile_fds(recording)?;
    Ok(())
}
