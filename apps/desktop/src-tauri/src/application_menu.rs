use tauri::{
    App, Emitter, Manager, Runtime,
    menu::{Menu, MenuItem, PredefinedMenuItem, Submenu},
};

const COMMANDS: &[(&str, &[(&str, &str)])] = &[
    (
        "File",
        &[
            ("new-connection", "New connection…"),
            ("open-workspace", "Open workspace…"),
            ("new-window", "New window"),
            ("close-tab", "Close tab"),
        ],
    ),
    (
        "Connection",
        &[
            ("connect", "Connect…"),
            ("disconnect", "Disconnect…"),
            ("edit-profile", "Edit profile…"),
            ("rename-profile", "Rename profile…"),
            ("remove-profile", "Remove saved connection…"),
        ],
    ),
    (
        "View",
        &[
            ("home", "Home"),
            ("explorer", "Explorer"),
            ("sql", "SQL"),
            ("activity", "Activity"),
            ("results", "Results"),
            ("commands", "Command palette…"),
        ],
    ),
    (
        "Data",
        &[
            ("transfer", "Transfer data…"),
            ("import", "Import…"),
            ("export", "Export…"),
            ("snapshots", "Saved schema snapshots"),
        ],
    ),
    (
        "Tools",
        &[
            ("analytics", "Join DuckDB & Parquet"),
            ("formatters", "Export formatters"),
            ("mcp", "AI integrations"),
        ],
    ),
    ("Help", &[("tool-guide", "Workbench guide")]),
];

pub(crate) fn install<R: Runtime>(app: &mut App<R>) -> tauri::Result<()> {
    let menu = Menu::new(app)?;
    #[cfg(target_os = "macos")]
    menu.append(&Submenu::with_items(
        app,
        "DataStratum",
        true,
        &[
            &PredefinedMenuItem::about(app, None, Some(tauri::menu::AboutMetadata::default()))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::hide(app, None)?,
            &PredefinedMenuItem::hide_others(app, None)?,
            &PredefinedMenuItem::show_all(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::quit(app, None)?,
        ],
    )?)?;
    for (group, commands) in COMMANDS {
        let submenu = Submenu::new(app, group, true)?;
        for (id, label) in *commands {
            submenu.append(&MenuItem::with_id(app, *id, *label, true, None::<&str>)?)?;
        }
        menu.append(&submenu)?;
        if *group == "File" {
            menu.append(&Submenu::with_items(
                app,
                "Edit",
                true,
                &[
                    &PredefinedMenuItem::undo(app, None)?,
                    &PredefinedMenuItem::redo(app, None)?,
                    &PredefinedMenuItem::separator(app)?,
                    &PredefinedMenuItem::cut(app, None)?,
                    &PredefinedMenuItem::copy(app, None)?,
                    &PredefinedMenuItem::paste(app, None)?,
                    &PredefinedMenuItem::select_all(app, None)?,
                ],
            )?)?;
        }
    }
    app.set_menu(menu)?;
    app.on_menu_event(|app, event| {
        let id = event.id().as_ref();
        if !COMMANDS
            .iter()
            .any(|(_, items)| items.iter().any(|(item, _)| *item == id))
        {
            return;
        }
        if let Some(window) = app
            .webview_windows()
            .into_values()
            .find(|window| window.is_focused().unwrap_or(false))
        {
            let _ = window.emit_to(window.label(), "workbench-menu", id);
        }
    });
    Ok(())
}
