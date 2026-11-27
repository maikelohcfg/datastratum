use std::{env, path::PathBuf, process::Command};

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let script = root.join("scripts/prepare_duckdb.py");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let target = env::var("TARGET").unwrap();
    println!("cargo:rerun-if-changed={}", script.display());
    println!("cargo:rerun-if-env-changed=CARGO_NET_OFFLINE");
    let python = if cfg!(windows) { "python" } else { "python3" };
    let mut prepare = Command::new(python);
    prepare
        .arg(&script)
        .args(["--target", &target])
        .arg("--link-dir")
        .arg(&out);
    if env::var("CARGO_NET_OFFLINE").as_deref() == Ok("true") {
        prepare.arg("--offline");
    }
    let status = prepare
        .status()
        .expect("Python 3 is required to prepare the pinned DuckDB build dependency");
    assert!(
        status.success(),
        "DuckDB runtime preparation failed for {target}"
    );
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=dylib=duckdb");
}
