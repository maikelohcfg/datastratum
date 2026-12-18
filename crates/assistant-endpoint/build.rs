fn main() {
    println!("cargo:rerun-if-changed=src/peer_macos.c");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new()
            .file("src/peer_macos.c")
            .warnings(true)
            .extra_warnings(true)
            .compile("assistant_peer");
    }
}
