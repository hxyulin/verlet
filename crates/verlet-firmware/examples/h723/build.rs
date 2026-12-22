fn main() {
    println!("cargo::rerun-if-changed=memory.x");
    println!("cargo::rustc-link-search={}", env!("CARGO_MANIFEST_DIR"));
    println!("cargo::rustc-link-arg-bins=-Tlink.x");
    println!("cargo::rustc-link-arg-bins=-Tverlet.x");
    if std::env::var_os("CARGO_FEATURE_IDENTITY").is_some() {
        println!("cargo::rustc-link-arg-bins=-Tverlet-identity.x");
        println!("cargo::rustc-link-arg-bins=--build-id=sha1");
    }
}
