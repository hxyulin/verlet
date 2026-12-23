fn main() {
    println!("cargo::rustc-check-cfg=cfg(verlet_bundled_cli)");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo::rerun-if-env-changed=VERLET_BUNDLED_CLI");
        if let Some(path) = std::env::var_os("VERLET_BUNDLED_CLI") {
            bundle_cli(std::path::Path::new(&path));
        }
    }
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=icons/verlet.ico");
        winresource::WindowsResource::new()
            .set_icon("icons/verlet.ico")
            .set("ProductName", "Verlet")
            .set("FileDescription", "Verlet")
            .compile()
            .expect("compile Windows desktop icon and version information");
    }
}

fn bundle_cli(path: &std::path::Path) {
    use flate2::{Compression, write::GzEncoder};
    use sha2::{Digest, Sha256};
    use std::{fs, io::Write};

    println!("cargo::rerun-if-changed={}", path.display());
    let bytes = fs::read(path).expect("read the release CLI");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let mut encoder = GzEncoder::new(
        fs::File::create(out.join("verlet.gz")).unwrap(),
        Compression::default(),
    );
    encoder.write_all(&bytes).unwrap();
    encoder.finish().unwrap();
    println!(
        "cargo::rustc-env=VERLET_CLI_SHA256={:x}",
        Sha256::digest(&bytes)
    );
    println!("cargo::rustc-cfg=verlet_bundled_cli");
}
