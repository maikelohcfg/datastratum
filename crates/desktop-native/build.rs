fn main() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap();
    if target_os == "macos" {
        let utility_peer = "src/tunnel/utility_peer.c";
        println!("cargo:rerun-if-changed={utility_peer}");
        cc::Build::new()
            .file(utility_peer)
            .compile("datastratum_utility_peer");
        let source = "src/native_entry/sheet.m";
        println!("cargo:rerun-if-changed={source}");
        cc::Build::new()
            .file(source)
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .compile("datastratum_credential_sheet");
        println!("cargo:rustc-link-lib=framework=AppKit");
    }
}
