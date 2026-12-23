fn main() {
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
