fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").expect("Cargo sets CARGO_MANIFEST_DIR");
    println!("cargo::rustc-link-arg-bins=-T{dir}/link.x");
    println!("cargo::rustc-link-arg-bins=-Tverlet.x");
    println!("cargo::rerun-if-changed=link.x");
}
