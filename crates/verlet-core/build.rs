// Cargo omits this script from the registry package, where the two
// versioned Git dependencies resolve to upstream probe-rs.
fn main() {
    if cfg!(feature = "probe-rs-batch") {
        println!("cargo::rustc-cfg=verlet_probe_batch");
    }
}
