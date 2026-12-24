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
    // The application's manifest, from tauri-build, asks for Common Controls
    // 6, which supply the EDIT and BUTTON controls of the Win32 dialog. Link
    // the same dependency into this crate's test binaries so that the dialog
    // test uses those controls too, not user32's older ones. Link arguments
    // apply only to this package's own binaries: the desktop keeps its own.
    if target_os == "windows" && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let manifest = "src/native_entry/tests/common-controls.manifest";
        println!("cargo:rerun-if-changed={manifest}");
        let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg=/MANIFESTINPUT:{dir}/{manifest}");
    }
}
