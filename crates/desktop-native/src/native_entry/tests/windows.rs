// A Windows-only test of the dialog manager and the native EDIT. The timer
// addresses only a popup owned by the hidden window created by this test.
use super::*;
use windows_sys::Win32::UI::{
    Controls::EM_GETPASSWORDCHAR,
    Input::KeyboardAndMouse::{GetFocus, IsWindowEnabled},
};

const SAMPLE: &str = "synthetic-🔐-fixture";
struct Driver {
    owner: HWND,
    replace: bool,
    step: usize,
    ticks: usize,
    failed: bool,
}
thread_local! { static DRIVER: RefCell<Option<Driver>> = const { RefCell::new(None) }; }

unsafe extern "system" fn drive(_: HWND, _: u32, _: usize, _: u32) {
    DRIVER.with_borrow_mut(|active| {
        let Some(d) = active else {
            return;
        };
        let dialog = unsafe { GetLastActivePopup(d.owner) };
        d.ticks += 1;
        if dialog.is_null()
            || dialog == d.owner
            || unsafe { GetWindow(dialog, GW_OWNER) } != d.owner
        {
            if d.ticks > 150 {
                d.failed = true;
                unsafe {
                    DestroyWindow(d.owner);
                }
            }
            return;
        }
        let field = unsafe { GetDlgItem(dialog, PASSWORD) };
        let click = |id| unsafe {
            SendMessageW(
                dialog,
                WM_COMMAND,
                id as usize,
                GetDlgItem(dialog, id) as isize,
            );
        };
        let ok = match d.step {
            0 => {
                let protected =
                    unsafe { GetWindowLongPtrW(field, GWL_STYLE) } & ES_PASSWORD as isize != 0;
                let disabled = unsafe { IsWindowEnabled(GetDlgItem(dialog, IDOK)) } == 0;
                let empty = length(dialog) == 0;
                // Common Controls 6 mask with a circle, user32's EDIT with '*':
                // the test binary must have the application's manifest.
                let masked =
                    unsafe { SendMessageW(field, EM_GETPASSWORDCHAR, 0, 0) } != '*' as isize;
                text(dialog, PASSWORD, SAMPLE);
                protected && disabled && empty && masked
            }
            1 if d.replace => {
                click(IDOK);
                true
            }
            2 if d.replace => {
                let focused = unsafe { GetFocus() == GetDlgItem(dialog, IDCANCEL) };
                click(BACK);
                focused && length(dialog) > 0
            }
            3 if d.replace => {
                click(IDOK);
                true
            }
            4 if d.replace => {
                click(IDOK);
                true
            }
            1 => {
                let disabled = unsafe {
                    IsWindowEnabled(GetDlgItem(dialog, DEVICE)) == 0
                        && IsWindowEnabled(GetDlgItem(dialog, IDOK)) == 0
                };
                click(SESSION);
                disabled
            }
            2 => {
                click(IDOK);
                true
            }
            _ => false,
        };
        d.step += 1;
        if !ok || d.ticks > 150 {
            d.failed = true;
            unsafe {
                EndDialog(dialog, IDCANCEL as isize);
            }
        }
    });
}

#[test]
#[ignore = "requires an interactive Windows desktop; uses only synthetic credentials"]
fn win32_owned_password_and_replacement() {
    for replace in [true, false] {
        let owner = unsafe {
            CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("DataStratum control fixture").as_ptr(),
                WS_OVERLAPPEDWINDOW,
                -5000,
                -5000,
                500,
                300,
                ptr::null_mut(),
                ptr::null_mut(),
                GetModuleHandleW(ptr::null()),
                ptr::null(),
            )
        };
        assert!(!owner.is_null());
        DRIVER.replace(Some(Driver {
            owner,
            replace,
            step: 0,
            ticks: 0,
            failed: false,
        }));
        let timer = unsafe { SetTimer(ptr::null_mut(), 0, 25, Some(drive)) };
        assert_ne!(timer, 0);
        let result = owned_dialog(
            owner,
            Prompt {
                target: "Synthetic staging\nDatabase role    fixture-reader".into(),
                context: EntryContext {
                    saved: true,
                    replacing: replace,
                    native_available: replace,
                },
                initial_session: false,
                api_key: false,
            },
        );
        unsafe {
            KillTimer(ptr::null_mut(), timer);
            if IsWindow(owner) != 0 {
                DestroyWindow(owner);
            }
        }
        let driver = DRIVER.take().unwrap();
        assert!(!driver.failed);
        let answer = result.unwrap().unwrap();
        assert_eq!(
            answer.storage,
            if replace {
                ProfileStorage::Native
            } else {
                ProfileStorage::Session
            }
        );
        assert!(answer.secret.expose() == SAMPLE.as_bytes());
    }
}
