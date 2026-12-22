#[path = "src/web_bundle.rs"]
mod web_bundle;

use std::{env, fs, io, path::PathBuf};

fn main() -> io::Result<()> {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=src/web_bundle.rs");
    println!("cargo::rerun-if-env-changed=VERLET_WEB_DIST");
    let mut embedded = String::from("&[");
    if let Some(path) = env::var_os("VERLET_WEB_DIST") {
        let dir = PathBuf::from(path).canonicalize()?;
        for name in web_bundle::FILES {
            let path = dir.join(name);
            println!("cargo::rerun-if-changed={}", path.display());
            web_bundle::read(&dir, name)?;
            embedded.push_str(&format!("({name:?}, include_bytes!({path:?}) as &[u8]),\n"));
        }
    }
    embedded.push(']');
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output directory"));
    fs::write(out.join("embedded.rs"), embedded)
}
