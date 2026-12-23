fn main() {
    println!("cargo::rustc-link-arg-bins=--nmagic");
    println!("cargo::rustc-link-arg-bins=-Tlink.x");
    println!("cargo::rustc-link-arg-bins=-Tverlet.x");
    println!("cargo::rustc-link-arg-bin=dm-mc02-can=-Tverlet-identity.x");
    println!("cargo::rustc-link-arg-bin=dm-mc02-can=--build-id=sha1");
}
