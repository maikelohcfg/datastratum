use datastratum_activity::Journal;
use datastratum_application::Activity;
use std::path::PathBuf;

pub(crate) async fn journal(directory: PathBuf) -> Result<Activity, String> {
    tokio::task::spawn_blocking(move || {
        let mut create = std::fs::DirBuilder::new();
        create.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            create.mode(0o700);
        }
        create
            .create(&directory)
            .map_err(|_| "Could not open private desktop state.")?;
        Journal::open(&directory.join("activity.sqlite"))
            .map(Activity::new)
            .map_err(|_| "Could not open the desktop activity journal.".to_owned())
    })
    .await
    .map_err(|_| "The desktop journal worker stopped.")?
}
