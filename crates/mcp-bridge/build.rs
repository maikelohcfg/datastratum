fn main() {
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap();
    match os.as_str() {
        "macos" => {
            println!("cargo:rerun-if-changed=src/pairing.m");
            cc::Build::new()
                .file("src/pairing.m")
                .flag("-fobjc-arc")
                .compile("datastratum_pairing");
            println!("cargo:rustc-link-lib=framework=AppKit");
        }
        "linux" => {
            println!("cargo:rerun-if-changed=src/pairing.c");
            let gtk = pkg_config::Config::new()
                .probe("gtk+-3.0")
                .expect("GTK 3 development files for the local pairing window");
            cc::Build::new()
                .file("src/pairing.c")
                .includes(gtk.include_paths)
                .compile("datastratum_pairing");
        }
        _ => {}
    }
}
