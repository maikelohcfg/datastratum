//! The exit's waits, which run on the main thread from Tauri's `RunEvent::Exit`.
//!
//! On macOS that thread is inside AppKit's run loop, and WebKit needs it: Tauri answers an
//! async command from the runtime worker that ran it, and `WKURLSchemeTaskImpl` called
//! from another thread waits until the main run loop has handed the answer over
//! (`callOnMainRunLoopAndWait`). A wait that parks the main thread therefore pins every
//! worker that answers the page meanwhile. Once all of them are pinned, the runtime runs
//! no task and fires no timer, so the exit's bounded waits never end. A sample of a hung
//! smoke launch showed exactly that: the main thread parked in `exiting`, and every
//! `tokio-rt-worker` in `-[WKURLSchemeTaskImpl didReceiveResponse:]`.
//!
//! So on macOS an exit wait runs its future on a thread of its own, and the main thread
//! keeps turning its run loop until the future has ended. The page's new requests are
//! refused from the moment the exit begins (`workbench_windows::exit_began`), so that
//! the turning run loop only finishes answers to work that was already running.

use std::{future::Future, time::Duration};

/// How long the whole exit may take before the process ends regardless: well past the
/// longest bounded wait in it (an import's `import_commands::EXIT_WAIT`, which runs with
/// the 2 s closes, followed by what is left of the usage batch's 2 s).
pub(crate) const EXIT_LIMIT: Duration = Duration::from_secs(30);

/// The process's exit code when the watchdog ended it (`EX_SOFTWARE`): never the
/// requested one, so that a smoke launch that needed it fails.
pub(crate) const EXIT_HUNG: i32 = 70;

/// End the process if the exit has not ended within `EXIT_LIMIT`. A plain thread that
/// needs neither the runtime nor the main thread, so a wait that can never end (a worker
/// stuck waiting for the main thread in a way the turning run loop does not serve, or a
/// lock that is never released) cannot keep the app asleep for ever. By then every
/// bounded wait has passed its bound, so it cuts short nothing the exit would still have
/// waited for.
pub(crate) fn watchdog() {
    arm(EXIT_LIMIT, || {
        eprintln!("DataStratum: the exit did not end in time, so the process ends now.");
        std::process::exit(EXIT_HUNG);
    });
}

fn arm(limit: Duration, expire: impl FnOnce() + Send + 'static) {
    // Without the thread there is no watchdog, but the exit goes on as before.
    let _ = std::thread::Builder::new()
        .name("exit-watchdog".into())
        .spawn(move || {
            std::thread::sleep(limit);
            expire();
        });
}

/// Run `work` to its end on the runtime. On macOS the calling thread's run loop keeps
/// turning meanwhile, so that an answer another thread hands to it is not stranded.
pub(crate) fn block_on<F>(work: F) -> F::Output
where
    F: Future + Send,
    F::Output: Send,
{
    #[cfg(target_os = "macos")]
    {
        std::thread::scope(|scope| {
            let waiter = std::thread::Builder::new()
                .name("exit-wait".into())
                .spawn_scoped(scope, move || tauri::async_runtime::block_on(work))
                .expect("the exit's waiting thread could not start");
            while !waiter.is_finished() {
                run_loop::turn(std::time::Duration::from_millis(10));
            }
            waiter
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        tauri::async_runtime::block_on(work)
    }
}

#[cfg(target_os = "macos")]
mod run_loop {
    use std::{ffi::c_void, time::Duration};

    /// `kCFRunLoopRunFinished`: the mode has no source or timer to wait for.
    const FINISHED: i32 = 1;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFRunLoopDefaultMode: *const c_void;
        fn CFRunLoopRunInMode(mode: *const c_void, seconds: f64, after_one_source: u8) -> i32;
    }

    /// Turn the calling thread's run loop in its default mode for up to `limit`: the
    /// sources WebKit and AppKit add for every common mode are served in it. Events are
    /// not taken from the window server here, so no click or key reaches a window.
    pub(super) fn turn(limit: Duration) {
        // SAFETY: the mode is CoreFoundation's own constant, and running the current
        // thread's run loop has no other precondition.
        let result = unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, limit.as_secs_f64(), 0) };
        if result == FINISHED {
            // Nothing to serve: do not spin.
            std::thread::sleep(limit);
        }
    }
}

#[cfg(test)]
mod watchdog_tests {
    use super::*;
    use std::{sync::mpsc, time::Instant};

    /// The watchdog outlasts every bounded wait of the exit, run one after the other.
    #[test]
    fn the_limit_is_past_every_bounded_wait() {
        let longest = crate::import_commands::EXIT_WAIT
            + crate::workspaces::CLOSE_WAIT
            + crate::usage_statistics::EXIT_WAIT;
        assert!(
            EXIT_LIMIT >= longest * 2,
            "{EXIT_LIMIT:?} against {longest:?}"
        );
    }

    /// It ends things only once its limit has passed, on a thread of its own.
    #[test]
    fn it_expires_after_its_limit_and_not_before() {
        let (expired, at) = mpsc::channel();
        let armed = Instant::now();
        arm(Duration::from_millis(200), move || {
            let _ = expired.send(Instant::now());
        });
        let at = at.recv_timeout(Duration::from_secs(5)).expect("it expired");
        assert!(at - armed >= Duration::from_millis(200));
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use std::{ffi::c_void, sync::mpsc, time::Duration};

    #[repr(C)]
    struct SourceContext {
        version: isize,
        info: *mut c_void,
        retain: *const c_void,
        release: *const c_void,
        copy_description: *const c_void,
        equal: *const c_void,
        hash: *const c_void,
        schedule: *const c_void,
        cancel: *const c_void,
        perform: unsafe extern "C" fn(*mut c_void),
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFRunLoopCommonModes: *const c_void;
        fn CFRunLoopGetCurrent() -> *mut c_void;
        fn CFRunLoopSourceCreate(
            allocator: *const c_void,
            order: isize,
            context: *mut SourceContext,
        ) -> *mut c_void;
        fn CFRunLoopAddSource(run_loop: *mut c_void, source: *mut c_void, mode: *const c_void);
        fn CFRunLoopSourceInvalidate(source: *mut c_void);
        fn CFRunLoopSourceSignal(source: *mut c_void);
        fn CFRunLoopWakeUp(run_loop: *mut c_void);
        fn CFRelease(object: *const c_void);
    }

    unsafe extern "C" fn perform(info: *mut c_void) {
        // SAFETY: `info` is the test's sender, alive until the source is invalidated.
        let handed = unsafe { &*(info as *const mpsc::Sender<()>) };
        let _ = handed.send(());
    }

    /// The waiting thread's run loop and a source on it, handed to the work's thread as
    /// WebKit's answer is: both may be signalled and woken from any thread.
    struct Target(*mut c_void, *mut c_void);
    unsafe impl Send for Target {}

    /// Work on another thread that waits until the waiting thread's run loop has served
    /// it, as WebKit does with an answer Tauri sends from a runtime worker: it is served
    /// while the exit waits. A wait that parks its thread (plain `block_on`) leaves the
    /// work waiting until its limit, and this test fails.
    #[test]
    fn work_that_needs_the_waiting_threads_run_loop_is_served() {
        let (handed, served) = mpsc::channel::<()>();
        let mut context = SourceContext {
            version: 0,
            info: &handed as *const mpsc::Sender<()> as *mut c_void,
            retain: std::ptr::null(),
            release: std::ptr::null(),
            copy_description: std::ptr::null(),
            equal: std::ptr::null(),
            hash: std::ptr::null(),
            schedule: std::ptr::null(),
            cancel: std::ptr::null(),
            perform,
        };
        // SAFETY: plain CoreFoundation calls on this thread's run loop; the source is
        // invalidated and released before `handed` goes out of scope.
        let (run_loop, source) = unsafe {
            let run_loop = CFRunLoopGetCurrent();
            let source = CFRunLoopSourceCreate(std::ptr::null(), 0, &mut context);
            CFRunLoopAddSource(run_loop, source, kCFRunLoopCommonModes);
            (run_loop, source)
        };
        let target = Target(run_loop, source);
        let answered = super::block_on(async move {
            let target = target;
            // SAFETY: both calls are documented as safe from any thread.
            unsafe {
                CFRunLoopSourceSignal(target.1);
                CFRunLoopWakeUp(target.0);
            }
            served.recv_timeout(Duration::from_secs(5)).is_ok()
        });
        unsafe {
            CFRunLoopSourceInvalidate(source);
            CFRelease(source);
        }
        assert!(
            answered,
            "the waiting thread's run loop did not serve the work"
        );
    }

    /// The future's own result comes back, and a panic in it reaches the caller.
    #[test]
    fn the_result_and_a_panic_come_back() {
        assert_eq!(super::block_on(async { 42 }), 42);
        let panicked = std::panic::catch_unwind(|| {
            super::block_on(async { panic!("inside the exit wait") });
        });
        assert!(panicked.is_err());
    }
}
