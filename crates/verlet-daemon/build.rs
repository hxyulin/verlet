fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The session schema imports the recording messages and reuses their Rust types.
    let recording = std::env::var("DEP_VERLET_RECORDING_PROTO_DIR")?;
    println!("cargo:rerun-if-changed=session.proto");
    println!("cargo:rerun-if-changed={recording}/recording.proto");
    let descriptor = protox::compile(["session.proto"], [".", &recording])?;
    prost_build::Config::new()
        .extern_path(".verlet.v1", "::verlet_recording::wire::pb")
        .compile_fds(descriptor)?;
    Ok(())
}
