fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").expect("Cargo sets CARGO_MANIFEST_DIR");
    println!("cargo::rustc-link-arg-bins=-T{dir}/link.x");
    println!("cargo::rustc-link-arg-bins=-Tverlet.x");
    println!("cargo::rerun-if-changed=link.x");
    if std::env::var_os("CARGO_FEATURE_IDENTITY").is_some() {
        println!("cargo::rustc-link-arg-bins=-Tverlet-identity.x");
        println!("cargo::rustc-link-arg-bins=--build-id=sha1");
    }
    if std::env::var_os("CARGO_FEATURE_SWD").is_some() {
        println!("cargo::rustc-link-arg-bins=--undefined=swd_start");
        println!("cargo::rustc-link-arg-bins=--undefined=swd_tick");
    }
    if std::env::var_os("CARGO_FEATURE_CAN").is_some() {
        for symbol in ["interrupt", "fd", "drops"] {
            println!("cargo::rustc-link-arg-bins=--undefined=can_{symbol}");
        }
    }
    // Nothing in this image calls the tuning functions. Keep them linked so
    // the image shows what they cost.
    if std::env::var_os("CARGO_FEATURE_PARAMETERS").is_some() {
        for symbol in ["start", "state", "submit", "take", "tick"] {
            println!("cargo::rustc-link-arg-bins=--undefined=tuning_{symbol}");
        }
    }
}
