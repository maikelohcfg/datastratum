//! The desktop's native pieces that need neither its commands nor its state:
//! the credential entry dialogs (AppKit sheet, GTK dialog, Win32 dialog), the
//! OpenSSH tunnels of saved profiles and the Windows package identity. They
//! live in their own crate so their tests build without the whole desktop
//! application.

pub mod native_entry;
pub mod package;
pub mod tunnel;
