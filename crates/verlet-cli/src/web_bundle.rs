// Shared by build.rs and --assets. Never resolve an HTTP request as a file path.
use std::{fs, io, path::Path};

pub const FILES: [&str; 8] = [
    "live.html",
    "live.js",
    "index.html",
    "viewer.js",
    "verlet.svg",
    "example.mcap",
    "verlet_web.js",
    "verlet_web_bg.wasm",
];

pub fn read(dir: &Path, name: &str) -> io::Result<Vec<u8>> {
    let path = dir.join(name);
    let bytes = fs::read(&path)
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
    let valid = match name {
        "verlet_web_bg.wasm" => bytes.starts_with(b"\0asm"),
        "live.js" | "viewer.js" | "verlet_web.js" | "index.html" | "live.html" => {
            std::str::from_utf8(&bytes).is_ok_and(|s| !s.trim().is_empty())
        }
        _ => !bytes.is_empty(),
    };
    if !valid {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid or incompatible web asset {}", path.display()),
        ));
    }
    Ok(bytes)
}
