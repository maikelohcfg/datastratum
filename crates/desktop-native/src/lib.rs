//! The desktop's native pieces that need neither its commands nor its state:
//! the credential entry dialogs (AppKit sheet, GTK dialog, Win32 dialog) and
//! the OpenSSH tunnels of saved profiles. They live in their own crate so
//! their tests build without the whole desktop application.

pub mod native_entry;
pub mod tunnel;
