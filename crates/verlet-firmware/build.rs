//! Puts the SDK linker scripts on the linker search path of the final firmware image.

use std::{env, fs, path::PathBuf};

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
    for script in ["verlet.x", "verlet-identity.x"] {
        fs::copy(script, out.join(script)).expect("copy linker script to OUT_DIR");
        println!("cargo::rerun-if-changed={script}");
    }
    println!("cargo::rustc-link-search={}", out.display());
}
