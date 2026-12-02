use datastratum_core::PortableWorkspaceView;

#[tauri::command]
pub(crate) async fn portable_choose(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
) -> Result<Option<PortableWorkspaceView>, String> {
    if window.label() != "main" {
        return Err("Choose a workspace in the main desktop window.".into());
    }
    let Some(path) = crate::export_picker::choose_workspace(window).await? else {
        return Ok(None);
    };
    crate::portable_workspace::open_folder(&app, path)
        .await
        .map(Some)
}
