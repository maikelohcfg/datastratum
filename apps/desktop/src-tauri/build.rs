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
        println!("cargo:rustc-link-arg=-weak_framework");
        println!("cargo:rustc-link-arg=UniformTypeIdentifiers");
        println!("cargo:rerun-if-changed=src/export_picker.m");
        cc::Build::new()
            .file("src/export_picker.m")
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .compile("datastratum_export_picker");
        let history = "src/sql_history.m";
        println!("cargo:rerun-if-changed={history}");
        cc::Build::new()
            .file(history)
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .compile("datastratum_editor_history");
        println!("cargo:rustc-link-lib=framework=WebKit");
    }
    let manifest = tauri_build::AppManifest::new().commands(&[
        "shell_ready",
        "workbench_context",
        "schema_objects",
        "export_formats",
        "export_pick_destination",
        "export_release_destination",
        "export_start",
        "export_list",
        "export_job",
        "export_cancel",
        "export_check",
        "export_cleanup",
        "table_open",
        "table_page",
        "table_follow",
        "table_draft",
        "table_stage",
        "table_discard",
        "table_rebase",
        "table_review",
        "table_apply",
        "table_receipt",
        "table_verify",
        "table_cancel",
        "table_available",
        "table_audit",
        "table_close",
        "table_close_request",
        "editor_open",
        "editor_preview",
        "editor_validate_format",
        "editor_start",
        "editor_peek",
        "editor_cancel",
        "editor_page",
        "editor_close",
        "editor_attached",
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
