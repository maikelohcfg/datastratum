use datastratum_mcp_bridge::{Endpoint, server, window};
use std::{ffi::OsStr, path::Path};
fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 1 && args[0] == "--pairing-window" {
        std::process::exit(window::present());
    }
    if args.len() != 5
        || args[0] != "serve"
        || args[1] != "--transport"
        || args[2] != "stdio"
        || args[3] != "--state-dir"
        || args[4] == OsStr::new("")
    {
        eprintln!("usage: datastratum-mcp serve --transport stdio --state-dir DIRECTORY");
        std::process::exit(2);
    }
    let Ok(endpoint) = Endpoint::for_state(Path::new(&args[4])) else {
        eprintln!("invalid_state_directory");
        std::process::exit(2);
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let code = runtime.block_on(server::run(endpoint));
    // A blocking stdin read owned by the SDK must not keep a finished connection alive.
    std::process::exit(code);
}
