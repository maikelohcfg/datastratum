//! Local trusted native formatters, installed without executing package code.
mod destination;
mod package;
mod registry;
mod worker;

pub use destination::Destination;
pub use package::{Package, Summary};
pub use registry::{Installed, Registry};
pub use worker::{Input, Output, run};

pub type Result<T> = std::result::Result<T, &'static str>;
pub const CAPABILITY: &str = "format-result-page";
pub const VERSION: u32 = 1;
pub const MAX_ROWS: usize = 1024;
pub const MAX_INPUT: usize = 2 * 1024 * 1024;
pub const MAX_OUTPUT: usize = 4 * 1024 * 1024;
