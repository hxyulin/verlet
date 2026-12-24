fn main() {
    println!("cargo::rustc-link-arg-bins=--nmagic");
    println!("cargo::rustc-link-arg-bins=-Tlink.x");
    println!("cargo::rustc-link-arg-bins=-Tverlet.x");
    for bin in ["dm-mc02-can", "dm-mc02-demo"] {
        println!("cargo::rustc-link-arg-bin={bin}=-Tverlet-identity.x");
        println!("cargo::rustc-link-arg-bin={bin}=--build-id=sha1");
    }
    println!("cargo::rustc-link-arg-bin=dm-mc02-demo=-Tdefmt.x");
}
