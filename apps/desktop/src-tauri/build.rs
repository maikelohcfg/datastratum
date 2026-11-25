fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let source = "src/native_entry/sheet.m";
        println!("cargo:rerun-if-changed={source}");
        cc::Build::new()
            .file(source)
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .compile("datastratum_credential_sheet");
        println!("cargo:rustc-link-lib=framework=AppKit");
    }
    let manifest = tauri_build::AppManifest::new().commands(&[
        "shell_ready",
        "workbench_context",
        "schema_objects",
        "profiles_list",
        "profile_open",
        "profile_save",
        "profile_discard",
        "profile_test",
        "profile_pin",
        "profile_connect",
        "profile_disconnect",
        "profile_credential",
        "profile_reconcile",
    ]);
    #[cfg(feature = "ipc-benchmark")]
    let manifest = {
        println!("cargo:rerun-if-changed=benchmark");
        manifest.permissions_path_pattern("benchmark/permissions/*.toml")
    };
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))
        .expect("could not prepare the desktop application");
}
