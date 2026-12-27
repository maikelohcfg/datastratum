//! Noninteractive status of the same destination used for native writes.

use crate::CredentialVault;
use std::sync::{OnceLock, mpsc};
use std::time::Duration;

const BUDGET: Duration = Duration::from_secs(2);
enum Request {
    Status(mpsc::Sender<bool>),
    Open(mpsc::Sender<Option<CredentialVault>>),
}

pub(super) fn accessible() -> bool {
    bounded(Request::Status).unwrap_or(false)
}

pub(super) fn open_native() -> Option<CredentialVault> {
    bounded(Request::Open).flatten()
}

fn bounded<T>(request: impl FnOnce(mpsc::Sender<T>) -> Request) -> Option<T> {
    // Platform APIs can ultimately call a desktop service. Limit wait time
    // and the number of outstanding calls even if that service stops replying.
    static WORKER: OnceLock<Option<mpsc::SyncSender<Request>>> = OnceLock::new();
    let worker = WORKER.get_or_init(|| {
        let (send, requests) = mpsc::sync_channel::<Request>(1);
        std::thread::Builder::new()
            .name("credential-access".into())
            .spawn(move || {
                for request in requests {
                    match request {
                        Request::Status(reply) => {
                            let _ = reply.send(platform_accessible());
                        }
                        Request::Open(reply) => {
                            let vault = CredentialVault::native()
                                .ok()
                                .filter(|_| platform_accessible());
                            let _ = reply.send(vault);
                        }
                    }
                }
            })
            .ok()
            .map(|_| send)
    });
    let (reply, result) = mpsc::channel();
    worker.as_ref()?.try_send(request(reply)).ok()?;
    result.recv_timeout(BUDGET).ok()
}

#[cfg(target_os = "macos")]
fn platform_accessible() -> bool {
    use core_foundation_sys::base::CFRelease;
    use security_framework_sys::base::SecKeychainRef;
    use security_framework_sys::keychain::{SecKeychainCopyDomainDefault, SecPreferencesDomain};

    // SecKeychain.h defines these flags. The system bindings expose the user
    // domain lookup but not this status function.
    const UNLOCKED_READ_WRITE: u32 = 1 | 2 | 4;
    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        fn SecKeychainGetStatus(keychain: SecKeychainRef, status: *mut u32) -> i32;
    }

    let mut keychain = std::ptr::null_mut();
    let mut flags = 0;
    // SAFETY: the successful Copy call returns a retained user-domain keychain.
    // Read only its status and release the reference exactly once.
    unsafe {
        if SecKeychainCopyDomainDefault(SecPreferencesDomain::User, &mut keychain) != 0
            || keychain.is_null()
        {
            return false;
        }
        let status = SecKeychainGetStatus(keychain, &mut flags);
        CFRelease(keychain.cast());
        status == 0 && flags & UNLOCKED_READ_WRITE == UNLOCKED_READ_WRITE
    }
}

#[cfg(target_os = "windows")]
fn platform_accessible() -> bool {
    use windows_sys::Win32::Security::Credentials::{
        CRED_PERSIST_ENTERPRISE, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CRED_TYPE_MAXIMUM,
        CredGetSessionTypes,
    };
    let mut types = [0; CRED_TYPE_MAXIMUM as usize];
    // SAFETY: the caller supplies exactly the advertised number of writable DWORDs.
    let ok = unsafe { CredGetSessionTypes(CRED_TYPE_MAXIMUM, types.as_mut_ptr()) };
    ok != 0
        && matches!(
            types[CRED_TYPE_GENERIC as usize],
            CRED_PERSIST_LOCAL_MACHINE | CRED_PERSIST_ENTERPRISE
        )
}

#[cfg(target_os = "linux")]
fn platform_accessible() -> bool {
    zbus::block_on(linux_status()).unwrap_or(false)
}

#[cfg(target_os = "linux")]
async fn linux_status() -> zbus::Result<bool> {
    use zbus::connection::Builder;
    use zbus::names::OwnedUniqueName;
    use zbus::{OwnedObjectPath, OwnedVariant};

    let bus = Builder::session().method_timeout(BUDGET).build().await?;
    // A unique name binds both operations to the same Secret Service provider
    // and does not activate a missing one. Avoid GetAll, which includes Items.
    let owner = async || -> zbus::Result<OwnedUniqueName> {
        bus.call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetNameOwner",
            &("org.freedesktop.secrets",),
        )
        .await?
        .body()
        .deserialize()
    };
    let provider = owner().await?;
    let collection: OwnedObjectPath = bus
        .call_method(
            Some(provider.as_str()),
            "/org/freedesktop/secrets",
            Some("org.freedesktop.Secret.Service"),
            "ReadAlias",
            &("default",),
        )
        .await?
        .body()
        .deserialize()?;
    if collection.as_str() == "/" {
        return Ok(false);
    }
    let locked: OwnedVariant = bus
        .call_method(
            Some(provider.as_str()),
            collection.as_str(),
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &("org.freedesktop.Secret.Collection", "Locked"),
        )
        .await?
        .body()
        .deserialize()?;
    Ok(!bool::try_from(locked)? && provider == owner().await?)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn platform_accessible() -> bool {
    false
}
