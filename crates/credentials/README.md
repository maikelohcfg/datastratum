# Credential vault

`CredentialVault::native()` opens the desktop operating system’s credential store. It uses a fixed DataStratum service identifier and generates a random UUID for each entry. Connection metadata can retain the opaque `CredentialRef` string. The store receives that identifier and the secret bytes. [Rust Keyring store API](https://docs.rs/keyring-core/1.1.0/keyring_core/)

| Platform | Store |
| --- | --- |
| macOS | Generic password item in the current user’s Keychain |
| Windows | Generic Credential Manager item with machine-local persistence |
| Linux | Freedesktop Secret Service using an encrypted D-Bus session |

`CredentialVault::session_only()` explicitly selects process memory. The desktop can offer this mode when the OS vault is unavailable or locked. Create and update borrow the caller’s secret so it can stay in native memory while the user chooses how to proceed. Dropping the session vault clears its entries. A fresh session vault cannot resolve the previous session’s references.

`CredentialVault::open_accessible_native()` returns a native handle when the current platform status permits offering device storage. The two-second deadline includes opening the provider. Use `native_accessible()` to recheck an existing handle. A status check reads no credential items and requests no unlock. Missing, locked or unverified storage disables the device option. One OS probe runs at a time, with at most one queued. Access can change before the actual operation, and an individual item can still have its own access restrictions.

| Platform | Status used by native entry |
| --- | --- |
| macOS | Security.framework reports the default user-domain keychain unlocked, readable and writable. This is the same keychain used by the credential provider. [Apple keychain status](https://developer.apple.com/documentation/security/seckeychaingetstatus(_:_:)) |
| Windows | Credential Manager reports that the current logon session allows generic credentials with local-machine or enterprise persistence. [Microsoft session types](https://learn.microsoft.com/en-us/windows/win32/api/wincred/nf-wincred-credgetsessiontypes) |
| Linux | The current Secret Service provider has a default collection whose `Locked` property is false. Queries use its unique D-Bus owner and request only that property. Secret Service exposes no separate general writability flag. [Default collection alias](https://specifications.freedesktop.org/secret-service/latest/org.freedesktop.Secret.Service.html) · [Collection properties](https://specifications.freedesktop.org/secret-service/latest/org.freedesktop.Secret.Collection.html) |

## Native caller contract

- Use `create` to allocate a reference, `resolve` to obtain a short-lived `SecretValue`, and `update` to replace an existing credential. `remove` returns whether the entry existed. After a confirmed removal, sequential reads and updates return `VaultError::Missing`.
- Handle `UnconfirmedChange(reference)` by reconciling that exact item with the OS vault. The crate performs no automatic write retries.
- Run native OS operations on a bounded worker. This crate serializes access to native items within the process. The integrating desktop broker must check the caller’s connection, session and grants before resolving a reference and invalidate affected sessions and grants after replacement or removal.
- On macOS and Windows, updating a secret checks that the entry exists and then calls an OS operation that can create or replace it. An external deletion between those calls can recreate the item. The broker must coordinate mutations from multiple DataStratum processes and enforce revocation in its own reference and session state even if a native entry reappears. External credential managers can change entries independently.
- Desktop profile saves reserve a new random native reference and atomically adopt it with the saved revision. On an explicit status check or discard, the live broker can compare the reserved item with the value still held in native memory. After process death it can identify an abandoned reference in DataStratum’s own service namespace and reclaim it. Recovery assumes an external credential manager has not independently written a new value to that exact abandoned UUID.
- Pass `SecretValue::expose()` directly to the native consumer and drop the value after use. A resolved value belongs to that caller until dropped. The buffer zeroizes on drop, redacts its debug representation and cannot be serialized. The crate stores no secret in DataStratum files. Application logs and IPC may carry opaque references and structured status.

## Verification

Run the portable tests from the repository root.

```sh
cargo test --locked -p datastratum-credentials
```

The opt-in native test creates a unique disposable item, rotates it, reads it through another vault handle, removes it and verifies its absence. Run it in a disposable account or a local account permitted to use its native vault.

```sh
cargo test --locked -p datastratum-credentials --test lifecycle native_lifecycle -- --ignored --exact
```

On Linux, run the native test with a private D-Bus session and an initialized, unlocked Secret Service keyring in a disposable account. A second invocation tests the explicit session-only fallback while D-Bus is unreachable.

```sh
DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent/datastratum-test-bus \
  cargo test --locked -p datastratum-credentials --test lifecycle \
    unavailable_secret_service_offers_explicit_session_mode -- --ignored --exact
```

With GNOME Keyring, D-Bus, `gdbus` and Python available in a disposable Linux account, run the access check below. It checks bounded opening on an unresponsive private socket, verifies the unlocked, locked and missing-alias results on private buses, and checks the collection state after each negative result.

```sh
cargo test --locked -p datastratum-credentials --test lifecycle isolated_secret_service_access -- --ignored --exact
```

### Linux adapter update, December 27, 2026

On Debian 12 x64 under emulation on an arm64 Mac, Rust 1.96.1, GNOME Keyring 42.1 and private D-Bus 1.14.10 sessions exercised the tests above with zbus 6.9.0 and zbus-secret-service-keyring-store 2.0.0. Native and session lifecycles passed, including locked, unlocked, missing alias and unavailable service checks. Opening against the unresponsive socket returned in 2.02 seconds.

A separate compatibility check used the previous adapter from revision `59df3938` and the updated adapter in different processes against one disposable collection. Each created a binary test value that the other read, updated and removed using the original reference. The creator verified the replacement bytes and the final absence. No real accounts or desktop keyrings were used.

### Results, November 25, 2026

| Environment | Observed result |
| --- | --- |
| macOS 27.2.1 arm64 | Bounded opening checked the unlocked user Keychain. Creating, replacing, reading through a second vault handle and deleting a disposable item passed. |
| Debian 12 x64 under emulation on an arm64 Mac | GNOME Keyring 42.1 on private D-Bus 1.14.10 sessions passed the lifecycle test. Both availability APIs distinguished an unlocked collection, a locked collection and an absent default alias. The two negative checks preserved the collection state. An unresponsive private socket returned from bounded opening in 2.01 seconds. An unreachable bus also exercised the explicit session-only fallback. |
| Windows x64 | The `x86_64-pc-windows-msvc` credential adapter and tests passed Clippy with warnings denied. Execution on Windows remains open. |
