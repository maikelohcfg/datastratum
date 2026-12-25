# datastratum-desktop-native

The desktop host's native pieces that need neither its commands nor its state. Only `datastratum-desktop` uses this crate. It is separate so that these tests build without the whole desktop application.

- `native_entry` shows the credential entry dialog over a Tauri window: an AppKit sheet (`sheet.m`), a GTK 3 dialog or a Win32 dialog. It returns the entered secret and the chosen storage and nothing else.
- `tunnel` implements `datastratum_ssh::Route` with a pinned OpenSSH `ssh -W` process, and checks that a utility's loopback socket belongs to the utility's own child process.
- `package` gives the Windows package family name when the desktop runs as an MSIX (Microsoft Store) package, and `None` everywhere else. The desktop uses it to give assistants the companion's execution alias instead of the versioned install folder.

The dialog tests need a desktop, so they are ignored by default. CI runs them as follows (see `.github/workflows/native.yml`):

| System | Test |
| --- | --- |
| Windows | `cargo test --release --locked -p datastratum-desktop-native --lib -- --ignored --exact native_entry::platform::tests::win32_owned_password_and_replacement` |
| Linux | `xvfb-run -a dbus-run-session -- cargo test --locked -p datastratum-desktop -p datastratum-desktop-native --lib -- --ignored --exact native_entry::platform::tests::gtk_owned_password_and_replacement` |
| macOS | `xcrun clang -fobjc-arc -fblocks -Wall -Werror -framework Cocoa src/native_entry/tests/appkit.m`, then run the result |

The other tests need no desktop: `cargo test --locked -p datastratum-desktop-native`. On Linux CI selects the desktop crate as well (`--lib` still runs only this crate's tests): the pair shares one feature resolution, so this crate reuses the desktop's build of Tauri instead of compiling another. The crate links Tauri, and on Linux WebKitGTK, so the workspace checks in `checks.yml` exclude it as they exclude the desktop crate.

The test `package::windows::a_test_process_has_no_package` checks the unpackaged answer of the real Windows call. It runs only on Windows. CI's Windows job runs it with the tunnel tests: `cargo test --release --locked --no-fail-fast -p datastratum-desktop-native --lib -- tunnel:: package::`.

On Windows the build script links the Common Controls 6 manifest that Tauri gives the application into this crate's test binary, so the Win32 dialog test uses the same controls as the application.
