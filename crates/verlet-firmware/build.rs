//! Puts `verlet.x` on the linker search path of the final firmware image.

use std::{env, fs, path::PathBuf};

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
    fs::copy("verlet.x", out.join("verlet.x")).expect("copy verlet.x to OUT_DIR");
    println!("cargo::rustc-link-search={}", out.display());
    println!("cargo::rerun-if-changed=verlet.x");
}
