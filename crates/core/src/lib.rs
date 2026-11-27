//! Platform-independent contracts shared by DataStratum adapters.

mod builder;
mod drafts;
mod editor;
mod execution;
mod export;
mod history;
mod keys;
mod mongo;
mod mysql_catalog;
mod mysql_editor;
mod mysql_table;
mod profiles;
mod result;
mod sqlite_catalog;
mod sqlite_editor;
mod sqlite_file;
mod sqlite_table;
mod table;

pub use builder::*;
pub use drafts::*;
pub use editor::*;
pub use execution::*;
pub use export::*;
pub use history::*;
pub use keys::*;
pub use mongo::*;
pub use mysql_catalog::*;
pub use mysql_editor::*;
pub use mysql_table::*;
pub use profiles::*;
pub use result::*;
pub use sqlite_catalog::*;
pub use sqlite_editor::*;
pub use sqlite_file::*;
pub use sqlite_table::*;
pub use table::*;
