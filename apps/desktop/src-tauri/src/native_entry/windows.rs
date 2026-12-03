use super::*;
use std::{
    cell::{Cell, RefCell},
    ptr,
    sync::mpsc,
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::CheckRadioButton,
        Input::KeyboardAndMouse::{EnableWindow, SetFocus},
        WindowsAndMessaging::*,
    },
};
use zeroize::Zeroizing;

const HEADING: i32 = 100;
const TARGET: i32 = 101;
const PASSWORD_LABEL: i32 = 102;
const PASSWORD: i32 = 103;
const STORAGE: i32 = 104;
const DEVICE: i32 = 105;
const SESSION: i32 = 106;
const STATUS: i32 = 107;
const RECHECK: i32 = 108;
const CONFIRM: i32 = 109;
const BACK: i32 = 110;
const TIMER: usize = 1;
const PROVIDER: &str = "Windows Credential Manager";
const EMPTY: &[u16] = &[0];

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

// Build a standard Win32 dialog template in dialog units. USER32 creates the
// actual EDIT, radio buttons and actions and supplies modal keyboard navigation.
struct Template(Vec<u8>);
impl Template {
    fn word(&mut self, value: u16) {
        self.0.extend(value.to_le_bytes());
    }
    fn dword(&mut self, value: u32) {
        self.0.extend(value.to_le_bytes());
    }
    fn align(&mut self) {
        self.0.resize(self.0.len().next_multiple_of(4), 0);
    }
    fn string(&mut self, text: &str) {
        for c in wide(text) {
            self.word(c);
        }
    }
    fn control(&mut self, class: u16, id: i32, layout: [u16; 4], title: &str, style: u32) {
        self.align();
        self.dword(WS_CHILD | WS_VISIBLE | style);
        self.dword(0);
        for coordinate in layout {
            self.word(coordinate);
        }
        self.word(id as u16);
        self.word(0xffff);
        self.word(class);
        self.string(title);
        self.word(0);
    }
}
fn dialog_template(api_key: bool) -> Vec<u32> {
    const BUTTON: u16 = 0x80;
    const EDIT: u16 = 0x81;
    const STATIC: u16 = 0x82;
    let mut t = Template(Vec::new());
    t.dword(
        WS_POPUP
            | WS_CAPTION
            | WS_SYSMENU
            | DS_MODALFRAME as u32
            | DS_SETFONT as u32
            | DS_CENTER as u32,
    );
    t.dword(0);
    t.word(14);
    for v in [0, 0, 308, 275, 0, 0] {
        t.word(v);
    }
    t.string("DataStratum");
    t.word(9);
    t.string("Segoe UI");
    t.control(STATIC, HEADING, [12, 10, 284, 13], "", 0);
    t.control(
        STATIC,
        111,
        [12, 28, 284, 11],
        word(api_key, "Database target"),
        0,
    );
    // A read-only scrolling control preserves the complete host, port and route
    // for long or IPv6 targets; its native value remains accessible to Narrator.
    t.control(
        EDIT,
        TARGET,
        [12, 41, 284, 66],
        "",
        WS_TABSTOP | WS_VSCROLL | ES_MULTILINE as u32 | ES_READONLY as u32,
    );
    t.control(
        STATIC,
        PASSWORD_LABEL,
        [12, 115, 284, 11],
        word(api_key, "Database password"),
        0,
    );
    t.control(
        EDIT,
        PASSWORD,
        [12, 128, 284, 15],
        "",
        WS_BORDER | WS_TABSTOP | WS_GROUP | ES_PASSWORD as u32 | ES_AUTOHSCROLL as u32,
    );
    t.control(STATIC, STORAGE, [12, 151, 284, 11], "Credential storage", 0);
    t.control(
        BUTTON,
        DEVICE,
        [12, 164, 284, 13],
        PROVIDER,
        WS_TABSTOP | WS_GROUP | BS_AUTORADIOBUTTON as u32,
    );
    t.control(
        BUTTON,
        SESSION,
        [12, 180, 284, 13],
        "This session only",
        BS_AUTORADIOBUTTON as u32,
    );
    t.control(STATIC, STATUS, [12, 198, 284, 27], "", WS_GROUP);
    t.control(
        BUTTON,
        RECHECK,
        [12, 226, 100, 15],
        "Check storage again",
        WS_TABSTOP,
    );
    t.control(STATIC, CONFIRM, [12, 120, 284, 72], "", 0);
    t.control(BUTTON, BACK, [12, 251, 44, 16], "Back", WS_TABSTOP);
    t.control(
        BUTTON,
        IDOK,
        [125, 251, 112, 16],
        "",
        WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
    );
    t.control(BUTTON, IDCANCEL, [244, 251, 52, 16], "Cancel", WS_TABSTOP);
    t.align();
    t.0.chunks_exact(4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect()
}

struct Sheet {
    prompt: Prompt,
    available: Cell<bool>,
    session: Cell<bool>,
    confirming: Cell<bool>,
    recheck: RefCell<Option<mpsc::Receiver<bool>>>,
    answer: RefCell<ResultChoice>,
}

fn text(window: HWND, id: i32, value: &str) {
    unsafe {
        SetDlgItemTextW(window, id, wide(value).as_ptr());
    }
}
fn visible(window: HWND, id: i32, show: bool) {
    unsafe {
        ShowWindow(GetDlgItem(window, id), if show { SW_SHOW } else { SW_HIDE });
    }
}
fn enabled(window: HWND, id: i32, enable: bool) {
    unsafe {
        EnableWindow(GetDlgItem(window, id), enable.into());
    }
}
fn length(window: HWND) -> i32 {
    unsafe { GetWindowTextLengthW(GetDlgItem(window, PASSWORD)) }
}

impl Sheet {
    fn refresh(&self, window: HWND) {
        let session = self.session.get();
        let confirm = self.confirming.get();
        let c = self.prompt.context;
        let api_key = self.prompt.api_key;
        text(window, HEADING, word(api_key, c.title(session, confirm)));
        text(
            window,
            PASSWORD_LABEL,
            word(
                api_key,
                if c.replacing && !session {
                    "New database password"
                } else {
                    "Database password"
                },
            ),
        );
        text(window, IDOK, c.primary(session, confirm));
        text(
            window,
            STATUS,
            if session && c.replacing {
                "Temporary override until DataStratum exits."
            } else if session {
                "Cleared when DataStratum exits."
            } else if !self.available.get() {
                "Credential Manager is unavailable or locked. Restore access and check again, or explicitly choose this session only."
            } else if c.saved {
                "Stored for your Windows user on this device."
            } else {
                word(
                    api_key,
                    "Stored in Credential Manager when you save this profile.",
                )
            },
        );
        text(
            window,
            CONFIRM,
            &format!("Storage    {PROVIDER}\r\n\r\n{}", word(api_key, c.effect())),
        );
        for id in [PASSWORD_LABEL, PASSWORD, STORAGE, DEVICE, SESSION, STATUS] {
            visible(window, id, !confirm);
        }
        visible(window, CONFIRM, confirm);
        visible(window, BACK, confirm);
        visible(
            window,
            RECHECK,
            !confirm && !session && !self.available.get(),
        );
        enabled(window, RECHECK, self.recheck.borrow().is_none());
        enabled(window, DEVICE, self.available.get());
        enabled(
            window,
            IDOK,
            length(window) > 0 && (session || self.available.get()),
        );
        unsafe {
            CheckRadioButton(
                window,
                DEVICE,
                SESSION,
                if session { SESSION } else { DEVICE },
            );
            // Give Tab to an enabled radio even when the initially checked
            // device destination is unavailable. Arrow keys select a destination.
            for (id, tab_stop) in [
                (DEVICE, !session && self.available.get()),
                (SESSION, session || !self.available.get()),
            ] {
                let radio = GetDlgItem(window, id);
                let style = GetWindowLongPtrW(radio, GWL_STYLE);
                SetWindowLongPtrW(
                    radio,
                    GWL_STYLE,
                    if tab_stop {
                        style | WS_TABSTOP as isize
                    } else {
                        style & !(WS_TABSTOP as isize)
                    },
                );
            }
            SendMessageW(
                window,
                DM_SETDEFID,
                if confirm { IDCANCEL } else { IDOK } as usize,
                0,
            );
        }
    }
    fn accept(&self, window: HWND) {
        let count = length(window);
        if count <= 0 || (!self.available.get() && !self.session.get()) {
            return;
        }
        if !self.session.get() && self.prompt.context.replacing && !self.confirming.replace(true) {
            self.refresh(window);
            unsafe {
                SetFocus(GetDlgItem(window, IDCANCEL));
            }
            return;
        }
        let mut buf = Zeroizing::new(vec![0u16; count as usize + 1]);
        let len =
            unsafe { GetDlgItemTextW(window, PASSWORD, buf.as_mut_ptr(), count + 1) } as usize;
        let choice = if len != count as usize {
            Err("Could not read the protected credential.".into())
        } else {
            String::from_utf16(&buf[..len])
                .map(|s| {
                    Some(EntryChoice {
                        secret: SecretValue::new(s.into_bytes()),
                        storage: if self.session.get() {
                            ProfileStorage::Session
                        } else {
                            ProfileStorage::Native
                        },
                    })
                })
                .map_err(|_| "The protected credential contains invalid Unicode.".to_owned())
        };
        *self.answer.borrow_mut() = choice;
        unsafe {
            SetDlgItemTextW(window, PASSWORD, EMPTY.as_ptr());
            EndDialog(window, IDOK as isize);
        }
    }
    fn start_recheck(&self, window: HWND) {
        if self.recheck.borrow().is_some() {
            return;
        }
        let (send, recv) = mpsc::channel();
        self.recheck.replace(Some(recv));
        enabled(window, RECHECK, false);
        std::thread::spawn(move || {
            let _ = send.send(storage_available());
        });
        unsafe {
            SetTimer(window, TIMER, 100, None);
        }
    }
    fn poll_recheck(&self, window: HWND) {
        let available = self
            .recheck
            .borrow()
            .as_ref()
            .and_then(|rx| match rx.try_recv() {
                Ok(available) => Some(available),
                Err(mpsc::TryRecvError::Disconnected) => Some(false),
                _ => None,
            });
        if let Some(available) = available {
            unsafe {
                KillTimer(window, TIMER);
            }
            self.recheck.replace(None);
            self.available.set(available);
            self.refresh(window);
            if !available {
                text(
                    window,
                    STATUS,
                    "Credential Manager is still unavailable or locked. Restore access and check again, or choose this session only.",
                );
            }
        }
    }
}

unsafe extern "system" fn procedure(window: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> isize {
    if message == WM_INITDIALOG {
        // The owner of the modal loop retains this state until DialogBox returns.
        unsafe {
            SetWindowLongPtrW(window, GWLP_USERDATA, lp);
        }
        let sheet = unsafe { &*(lp as *const Sheet) };
        text(window, TARGET, &sheet.prompt.target.replace('\n', "\r\n"));
        sheet.refresh(window);
        unsafe {
            SetFocus(GetDlgItem(window, PASSWORD));
        }
        return 0; // focus was set explicitly
    }
    let state = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) as *const Sheet };
    if state.is_null() {
        return 0;
    }
    // Only shared references cross synchronous Win32 calls, which can reenter this procedure.
    let sheet = unsafe { &*state };
    let id = (wp & 0xffff) as i32;
    match message {
        WM_CLOSE => unsafe {
            SetDlgItemTextW(window, PASSWORD, EMPTY.as_ptr());
            EndDialog(window, IDCANCEL as isize);
        },
        WM_COMMAND => match (id, (wp >> 16) as u32) {
            (IDCANCEL, _) => unsafe {
                SetDlgItemTextW(window, PASSWORD, EMPTY.as_ptr());
                EndDialog(window, IDCANCEL as isize);
            },
            (IDOK, BN_CLICKED) => sheet.accept(window),
            (BACK, BN_CLICKED) => {
                sheet.confirming.set(false);
                sheet.refresh(window);
                unsafe {
                    SetFocus(GetDlgItem(window, PASSWORD));
                }
            }
            (DEVICE | SESSION, BN_CLICKED) => {
                if id == SESSION || sheet.available.get() {
                    sheet.session.set(id == SESSION);
                    sheet.refresh(window);
                }
            }
            (PASSWORD, EN_CHANGE) => enabled(
                window,
                IDOK,
                length(window) > 0 && (sheet.session.get() || sheet.available.get()),
            ),
            (RECHECK, BN_CLICKED) => sheet.start_recheck(window),
            _ => return 0,
        },
        WM_TIMER if wp == TIMER => sheet.poll_recheck(window),
        WM_NCDESTROY => {
            unsafe {
                SetWindowLongPtrW(window, GWLP_USERDATA, 0);
            }
            return 0;
        }
        _ => return 0,
    }
    1
}

fn owned_dialog(parent: HWND, prompt: Prompt) -> ResultChoice {
    let sheet = Sheet {
        available: Cell::new(prompt.context.native_available),
        session: Cell::new(prompt.initial_session),
        prompt,
        confirming: Cell::new(false),
        recheck: RefCell::new(None),
        answer: RefCell::new(Ok(None)),
    };
    let template = dialog_template(sheet.prompt.api_key);
    let code = unsafe {
        DialogBoxIndirectParamW(
            GetModuleHandleW(ptr::null()),
            template.as_ptr().cast(),
            parent,
            Some(procedure),
            &sheet as *const Sheet as isize,
        )
    };
    if code == -1 {
        Err(OPEN_ERROR.into())
    } else {
        sheet.answer.into_inner()
    }
}

pub(super) fn show(window: &tauri::WebviewWindow, prompt: Prompt, reply: Reply) {
    let result = window
        .hwnd()
        .map_err(|_| OPEN_ERROR.to_owned())
        .and_then(|owner| owned_dialog(owner.0, prompt));
    let _ = reply.send(result);
}

#[cfg(test)]
#[path = "tests/windows.rs"]
mod tests;
