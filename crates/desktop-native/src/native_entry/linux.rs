use super::*;
use gtk::{DialogFlags, ResponseType, glib, prelude::*};
use std::{cell::Cell, ffi::CStr, rc::Rc};

const BACK: ResponseType = ResponseType::Other(7);
const STORE: &str = "Secret Service keyring";

struct Sheet {
    dialog: gtk::Dialog,
    heading: gtk::Label,
    entry_box: gtk::Box,
    field_label: gtk::Label,
    field: gtk::Entry,
    device: gtk::RadioButton,
    session: gtk::RadioButton,
    status: gtk::Label,
    retry: gtk::Button,
    confirmation: gtk::Label,
    back: gtk::Widget,
    cancel: gtk::Widget,
    primary: gtk::Button,
    context: EntryContext,
    api_key: bool,
    available: Cell<bool>,
    confirming: Cell<bool>,
    destroyed: Cell<bool>,
}

fn label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_line_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_max_width_chars(62);
    label
}

impl Sheet {
    fn new(parent: &impl IsA<gtk::Window>, prompt: Prompt) -> Rc<Self> {
        let dialog = gtk::Dialog::with_buttons(
            Some("DataStratum"),
            Some(parent),
            DialogFlags::MODAL | DialogFlags::DESTROY_WITH_PARENT,
            &[],
        );
        dialog.set_default_size(480, -1);
        let area = dialog.content_area();
        area.set_border_width(16);
        area.set_spacing(10);
        let heading = label("");
        let summary = label(&prompt.target);
        area.add(&heading);
        area.add(&summary);
        let entry_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
        area.add(&entry_box);
        let field_label = label(word(prompt.api_key, "Database password"));
        let field = gtk::Entry::new();
        field.set_visibility(false);
        field.set_input_purpose(gtk::InputPurpose::Password);
        field.set_input_hints(gtk::InputHints::NO_SPELLCHECK);
        field.set_activates_default(true);
        field_label.set_mnemonic_widget(Some(&field));
        if let Some(accessible) = field.accessible() {
            gtk::atk::prelude::AtkObjectExt::set_description(&accessible, &prompt.target);
        }
        let device = gtk::RadioButton::with_label(STORE);
        let session = gtk::RadioButton::with_label_from_widget(&device, "This session only");
        if prompt.initial_session {
            session.set_active(true);
        } else {
            device.set_active(true);
        }
        let status = label("");
        let retry = gtk::Button::with_label("Check storage again");
        entry_box.add(&field_label);
        entry_box.add(&field);
        entry_box.add(&label("Credential storage"));
        entry_box.add(&device);
        entry_box.add(&session);
        entry_box.add(&status);
        entry_box.add(&retry);
        let confirmation = label(&format!(
            "Storage    {STORE}\n{}",
            word(prompt.api_key, prompt.context.effect())
        ));
        area.add(&confirmation);
        let back = dialog.add_button("Back", BACK);
        let cancel = dialog.add_button("Cancel", ResponseType::Cancel);
        let primary = dialog
            .add_button("Use credential", ResponseType::Accept)
            .downcast::<gtk::Button>()
            .expect("GTK dialog action is a button");

        let sheet = Rc::new(Self {
            dialog,
            heading,
            entry_box,
            field_label,
            field,
            device,
            session,
            status,
            retry,
            confirmation,
            back,
            cancel,
            primary,
            context: prompt.context,
            api_key: prompt.api_key,
            available: Cell::new(prompt.context.native_available),
            confirming: Cell::new(false),
            destroyed: Cell::new(false),
        });
        let weak = Rc::downgrade(&sheet);
        sheet.field.connect_changed(move |_| {
            if let Some(s) = weak.upgrade() {
                s.enable_primary();
            }
        });
        let weak = Rc::downgrade(&sheet);
        sheet.session.connect_toggled(move |_| {
            if let Some(s) = weak.upgrade() {
                s.refresh();
            }
        });
        let weak = Rc::downgrade(&sheet);
        sheet.retry.connect_clicked(move |button| {
            button.set_sensitive(false);
            let weak = weak.clone();
            glib::MainContext::default().spawn_local(async move {
                let available = tauri::async_runtime::spawn_blocking(storage_available).await.unwrap_or(false);
                if let Some(s) = weak.upgrade() {
                    s.available.set(available);
                    s.retry.set_sensitive(true);
                    s.refresh();
                    if !available { s.status.set_text("The keyring is still unavailable or locked. Restore access and check again, or choose this session only."); }
                }
            });
        });
        let weak = Rc::downgrade(&sheet);
        sheet.dialog.connect_destroy(move |dialog| {
            if let Some(s) = weak.upgrade() {
                s.destroyed.set(true);
                s.field.set_text("");
            }
            dialog.response(ResponseType::Cancel);
        });
        // The top-level dialog first appears when run_future has installed its
        // response handler. Its owner can close even before the first poll.
        sheet.dialog.content_area().show_all();
        sheet.cancel.show();
        sheet.primary.show();
        sheet.refresh();
        sheet.field.grab_focus();
        sheet
    }

    fn enable_primary(&self) {
        self.primary.set_sensitive(
            self.field.text_length() > 0 && (self.session.is_active() || self.available.get()),
        );
    }

    fn refresh(&self) {
        let session = self.session.is_active();
        let confirm = self.confirming.get();
        self.heading
            .set_text(word(self.api_key, self.context.title(session, confirm)));
        self.field_label.set_text(word(
            self.api_key,
            if self.context.replacing && !session {
                "New database password"
            } else {
                "Database password"
            },
        ));
        self.device.set_sensitive(self.available.get());
        self.entry_box.set_visible(!confirm);
        self.confirmation.set_visible(confirm);
        self.back.set_visible(confirm);
        self.retry.set_visible(!self.available.get() && !session);
        self.status.set_text(if session && self.context.replacing { "Temporary override until DataStratum exits." }
            else if session { "Cleared when DataStratum exits." }
            else if !self.available.get() { "The Secret Service keyring is unavailable or locked. Restore access and check again, or explicitly choose this session only." }
            else if self.context.saved { "Stored in your desktop keyring on this device." }
            else { word(self.api_key, "Stored in your desktop keyring when you save this profile.") });
        self.primary
            .set_label(self.context.primary(session, confirm));
        self.dialog.set_default_response(if confirm {
            ResponseType::Cancel
        } else {
            ResponseType::Accept
        });
        self.enable_primary();
    }

    async fn answer(&self) -> Option<EntryChoice> {
        loop {
            if self.destroyed.get() {
                return None;
            }
            match self.dialog.run_future().await {
                BACK => {
                    self.confirming.set(false);
                    self.refresh();
                    self.field.grab_focus();
                }
                ResponseType::Accept if self.primary.is_sensitive() => {
                    let session = self.session.is_active();
                    if self.context.replacing && !session && !self.confirming.replace(true) {
                        self.refresh();
                        self.cancel.grab_focus();
                        continue;
                    }
                    // gtk_entry_get_text borrows the native buffer; do not create an extra
                    // GLib-owned plaintext string. The single Rust copy zeroizes on drop.
                    let bytes = unsafe {
                        CStr::from_ptr(gtk::ffi::gtk_entry_get_text(self.field.as_ptr())).to_bytes()
                    };
                    return Some(EntryChoice {
                        secret: SecretValue::new(bytes.to_vec()),
                        storage: if session {
                            ProfileStorage::Session
                        } else {
                            ProfileStorage::Native
                        },
                    });
                }
                _ => return None,
            }
        }
    }
}

pub(super) fn show(window: &tauri::WebviewWindow, prompt: Prompt, reply: Reply) {
    let Ok(parent) = window.gtk_window() else {
        let _ = reply.send(Err(OPEN_ERROR.into()));
        return;
    };
    let sheet = Sheet::new(&parent, prompt);
    glib::MainContext::default().spawn_local(async move {
        let choice = sheet.answer().await;
        sheet.field.set_text("");
        sheet.dialog.close();
        let _ = reply.send(Ok(choice));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    #[ignore = "requires GTK3 with a display, e.g. Xvfb; uses synthetic input and no vault"]
    fn gtk_owned_password_and_replacement() {
        gtk::init().expect("GTK display");
        let main = glib::MainContext::default();
        main.block_on(async {
            let owner = gtk::Window::new(gtk::WindowType::Toplevel);
            owner.show();
            let open = |available, replacing| Sheet::new(&owner, Prompt {
                target: "Synthetic staging\nDatabase role    fixture-reader\nHost and port    localhost:5432".into(),
                context: EntryContext { saved: true, replacing, native_available: available },
                initial_session: false,
                api_key: false,
            });
            let sample = "synthetic-🔐-fixture";
            let start = |sheet: &Rc<Sheet>| {
                let sheet = Rc::clone(sheet);
                main.spawn_local(async move { sheet.answer().await })
            };
            let tick = || glib::timeout_future(Duration::from_millis(12));

            let sheet = open(true, true);
            assert!(sheet.dialog.is_modal());
            assert_eq!(sheet.dialog.transient_for().as_ref(), Some(&owner));
            assert!(!EntryExt::is_visible(&sheet.field));
            assert_eq!(sheet.field.input_purpose(), gtk::InputPurpose::Password);
            let accessible = sheet.field.accessible().unwrap();
            assert_eq!(gtk::atk::prelude::AtkObjectExt::role(&accessible), gtk::atk::Role::PasswordText);
            assert_eq!(sheet.field.text_length(), 0);
            assert!(!sheet.primary.is_sensitive());
            let answer = start(&sheet); tick().await;
            sheet.field.set_text(sample); sheet.primary.clicked(); tick().await;
            assert!(sheet.confirming.get());
            assert!(sheet.cancel.has_focus() || sheet.cancel.is_focus());
            assert_eq!(sheet.primary.label().as_deref(), Some("Replace credential"));
            sheet.dialog.response(BACK); tick().await;
            assert!(!sheet.confirming.get());
            assert!(sheet.field.text_length() > 0);
            sheet.primary.clicked(); tick().await; sheet.primary.clicked();
            let choice = answer.await.unwrap().unwrap();
            assert_eq!(choice.storage, ProfileStorage::Native);
            assert!(choice.secret.expose() == sample.as_bytes());
            sheet.field.set_text(""); sheet.dialog.close();

            let sheet = open(false, false);
            let answer = start(&sheet); tick().await;
            sheet.field.set_text(sample);
            assert!(!sheet.device.is_sensitive() && !sheet.session.is_active() && !sheet.primary.is_sensitive());
            sheet.session.set_active(true);
            assert!(sheet.primary.is_sensitive());
            sheet.primary.clicked();
            assert_eq!(answer.await.unwrap().unwrap().storage, ProfileStorage::Session);
            sheet.field.set_text(""); sheet.dialog.close();

            let sheet = open(true, true);
            let answer = start(&sheet); tick().await;
            sheet.field.set_text(sample); sheet.dialog.response(ResponseType::Cancel);
            assert!(answer.await.unwrap().is_none());
            sheet.field.set_text(""); sheet.dialog.close(); owner.close();
        });
    }
}
