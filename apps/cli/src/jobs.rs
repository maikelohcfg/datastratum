use crate::artifacts::{Result, print};
use cap_primitives::fs as cap;
use clap::{Args, Subcommand};
use datastratum_application::connection::{ConnectionMode, LauncherConnection};
use datastratum_postgres::{backup, snapshot};
use datastratum_workspace::{Folder, Snapshot, job::Job};
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Args)]
pub struct Selected {
    #[arg(long)]
    workspace: PathBuf,
    #[arg(long)]
    job: String,
}

#[derive(Subcommand)]
pub enum JobCommand {
    /// Print the exact job definition and fingerprint for local review.
    Inspect(Selected),
    /// Run once against the explicitly mapped environment connection.
    Run {
        #[command(flatten)]
        selected: Selected,
        /// Exact workspace fingerprint reported by job inspect.
        #[arg(long)]
        trust: String,
        /// Name of the portable reference being mapped to PGHOST/PGDATABASE/PGUSER.
        #[arg(long)]
        reference: String,
        /// Existing destination folder for a new private directory for this run.
        #[arg(long)]
        output_dir: PathBuf,
    },
}

fn inspect(selected: &Selected) -> Result<(Folder, Snapshot, Job)> {
    let folder = Folder::open(&std::path::absolute(&selected.workspace)?)?;
    let snapshot = folder.inspect()?;
    let job = snapshot
        .jobs
        .iter()
        .find(|j| j.id == selected.job)
        .cloned()
        .ok_or("Unknown workspace job.")?;
    Ok((folder, snapshot, job))
}

pub async fn run(command: JobCommand, mode: ConnectionMode) -> Result<()> {
    let JobCommand::Run {
        selected,
        trust,
        reference,
        output_dir,
    } = command
    else {
        let JobCommand::Inspect(selected) = command else {
            unreachable!()
        };
        let (_, snapshot, job) = inspect(&selected)?;
        let definition = snapshot
            .files
            .iter()
            .find(|f| f.path == job.path)
            .ok_or("Missing job definition.")?;
        return print(
            &json!({"workspace":snapshot.name,"fingerprint":snapshot.fingerprint,"job":job.id,"reference":job.reference,"definition":definition.content}),
        );
    };
    let (folder, snapshot, job) = inspect(&selected)?;
    if snapshot.fingerprint != trust || job.reference != reference {
        return Err("The workspace or connection reference differs from the reviewed job.".into());
    }
    let target = LauncherConnection::from_environment(mode)?;
    let access = target.backup_access()?;
    let mut session = target.connect().await?;
    let origin = backup::probe(&mut session).await?;
    let tools = backup::discover(origin.major)?;
    if folder.inspect()?.fingerprint != trust {
        return Err("Workspace changed before starting.".into());
    }
    let output_root = Folder::open(&std::path::absolute(&output_dir)?)?;
    for ancestor in output_root.path().ancestors() {
        if Folder::open(ancestor)?.same_directory(&folder) {
            return Err("Choose a backup directory outside the shared workspace.".into());
        }
    }
    #[cfg(windows)]
    datastratum_workspace::windows_acl::check(output_root.path(), true)?;
    let run = RunDirectory::create(&output_root)?;
    let mut stop = Stop::listen()?;
    eprintln!("Job output: {}", run.folder.path().display());
    let mut step = "snapshot";
    let operation: Result<_> = async {
        let capture = tokio::select! {
            biased;
            _ = stop.signal.wait_for(|v| *v) => return Err(Cancelled.into()),
            schema = snapshot::capture(&mut session, &job.schema) => snapshot::PortableCapture::from(schema?),
        };
        run.json("snapshot.json", &capture, Some(&stop.signal))?;
        stop.check()?;
        step = "backup";
        // pg_dump/pg_restore require ordinary filenames. Only verified bytes are
        // copied out of this private scratch area into the held output directory.
        let scratch = scratch()?;
        let spool = scratch.path().join("database.dump");
        let archive = {
            let dump = backup::dump(&mut session, &origin, &access, &tools, &spool, &stop.flag);
            tokio::pin!(dump);
            tokio::select! { biased;
                _ = stop.signal.wait_for(|v| *v) => { let _ = dump.await; return Err(Cancelled.into()); },
                archive = &mut dump => archive?,
            }
        };
        stop.check()?;
        step = "verify";
        {
            let verify = backup::verify_archive_toc(&archive, &tools, &stop.flag);
            tokio::pin!(verify);
            tokio::select! { biased;
                _ = stop.signal.wait_for(|v| *v) => { let _ = verify.await; return Err(Cancelled.into()); },
                result = &mut verify => result?,
            }
        }
        run.publish("database.dump", Some(&stop.signal), |file| {
            copy_archive(&archive, file, &stop)
        })?;
        Ok(json!({"phase":"completed","snapshotFingerprint":capture.fingerprint,"archiveSha256":archive.sha256,"archiveBytes":archive.bytes,"verification":"archive_toc"}))
    }.await;
    let closed = session.close().await;
    let outcome = match &operation {
        Ok(ok) => ok.clone(),
        Err(error) => {
            json!({"phase":if error.is::<Cancelled>() {"cancelled"} else {"failed"}, "step":step})
        }
    };
    let receipt = json!({"job":job.id,"workspaceFingerprint":trust,"outputDirectory":run.folder.path(),"database":origin.name,"role":origin.role,"outcome":outcome});
    run.json("receipt.json", &receipt, None)?;
    print(&receipt)?;
    operation?;
    closed?;
    Ok(())
}

#[derive(Debug)]
struct Cancelled;
impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Job cancelled.")
    }
}
impl std::error::Error for Cancelled {}

struct Stop {
    signal: tokio::sync::watch::Receiver<bool>,
    flag: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}
impl Stop {
    fn listen() -> Result<Self> {
        #[cfg(unix)]
        let mut interrupt =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
        #[cfg(windows)]
        let mut interrupt = tokio::signal::windows::ctrl_c()?;
        let flag = Arc::new(AtomicBool::new(false));
        let shared = flag.clone();
        let (tx, signal) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(async move {
            if interrupt.recv().await.is_some() {
                tx.send_modify(|stopped| {
                    *stopped = true;
                    shared.store(true, Ordering::Release);
                });
            }
        });
        Ok(Self { signal, flag, task })
    }
    fn check(&self) -> Result<()> {
        if *self.signal.borrow() {
            Err(Cancelled.into())
        } else {
            Ok(())
        }
    }
}
impl Drop for Stop {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn scratch() -> Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("datastratum-backup-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(windows)]
    datastratum_workspace::windows_acl::check(&std::env::temp_dir(), true)?;
    let dir = builder.tempdir()?;
    #[cfg(windows)]
    datastratum_workspace::windows_acl::check(dir.path(), true)?;
    Ok(dir)
}

fn copy_archive(archive: &backup::Archive, dest: &mut File, stop: &Stop) -> Result<()> {
    let mut source = File::open(&archive.path)?;
    let metadata = source.metadata()?;
    if !metadata.is_file() || metadata.len() != archive.bytes || archive.bytes == 0 {
        return Err("Archive does not match its receipt.".into());
    }
    let mut hash = Sha256::new();
    let mut buf = [0; 65536];
    let mut copied = 0;
    loop {
        stop.check()?;
        let n = source.read(&mut buf)?;
        if n == 0 {
            break;
        }
        copied += n as u64;
        if copied > archive.bytes {
            return Err("Archive size changed.".into());
        }
        hash.update(&buf[..n]);
        dest.write_all(&buf[..n])?;
    }
    if copied != archive.bytes || format!("{:x}", hash.finalize()) != archive.sha256 {
        return Err("Archive does not match its receipt.".into());
    }
    Ok(())
}

struct RunDirectory {
    folder: Folder,
    dir: File,
}
impl RunDirectory {
    fn create(root: &Folder) -> Result<Self> {
        let root_dir = root.clone_directory_handle()?;
        let name = PathBuf::from(format!("datastratum-job-{}", uuid::Uuid::new_v4()));
        let options = cap::DirOptions::new();
        #[cfg(unix)]
        let options = {
            use cap::DirBuilderExt;
            let mut options = options;
            options.mode(0o700);
            options
        };
        cap::create_dir(&root_dir, &name, &options)?;
        let dir = cap::open_dir_nofollow(&root_dir, &name)?;
        let folder = Folder::open(&root.path().join(&name))?;
        if same_file::Handle::from_file(dir.try_clone()?)?
            != same_file::Handle::from_file(folder.clone_directory_handle()?)?
        {
            return Err("The job output directory changed.".into());
        }
        #[cfg(windows)]
        datastratum_workspace::windows_acl::check(folder.path(), true)?;
        // cap-primitives uses O_PATH for directories on Linux. Publication needs
        // fsync, so retain the readable handle to the directory verified above.
        #[cfg(target_os = "linux")]
        let dir = folder.clone_directory_handle()?;
        root.is_current()?;
        Ok(Self { folder, dir })
    }
    fn json(
        &self,
        name: &str,
        data: &impl Serialize,
        stop: Option<&tokio::sync::watch::Receiver<bool>>,
    ) -> Result<()> {
        self.publish(name, stop, |file| {
            serde_json::to_writer(&mut *file, data)?;
            file.write_all(b"\n")?;
            Ok(())
        })
    }
    fn publish(
        &self,
        name: &str,
        stop: Option<&tokio::sync::watch::Receiver<bool>>,
        write: impl FnOnce(&mut File) -> Result<()>,
    ) -> Result<()> {
        self.folder.is_current()?;
        let temp = PathBuf::from(format!(".{}.partial", uuid::Uuid::new_v4()));
        let mut options = cap::OpenOptions::new();
        options
            .write(true)
            .create_new(true)
            ._cap_fs_ext_follow(cap::FollowSymlinks::No);
        #[cfg(unix)]
        {
            use cap::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = cap::open(&self.dir, &temp, &options)?;
        let result = (|| {
            write(&mut file)?;
            file.sync_all()?;
            self.folder.is_current()?;
            // Synchronize publication with the signal watcher. The file is
            // either published in full or cancellation wins this boundary.
            {
                let gate = stop.map(|r| r.borrow());
                if gate.as_deref().copied().unwrap_or(false) {
                    return Err(Cancelled.into());
                }
                cap::hard_link(&self.dir, &temp, &self.dir, Path::new(name))?;
            }
            #[cfg(unix)]
            self.dir.sync_all()?;
            self.folder.is_current()?;
            Ok(())
        })();
        drop(file);
        cap::remove_file(&self.dir, &temp)?;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn publishes_complete_job_files_without_replacing_an_existing_receipt() {
        let tmp = tempfile::tempdir().unwrap();
        let root = Folder::open(tmp.path()).unwrap();
        let run = RunDirectory::create(&root).unwrap();
        run.json("snapshot.json", &json!({"version": 1}), None)
            .unwrap();
        let receipt = json!({"phase": "completed"});
        run.json("receipt.json", &receipt, None).unwrap();
        assert!(
            run.json("receipt.json", &json!({"phase": "failed"}), None)
                .is_err()
        );
        let bytes = std::fs::read(run.folder.path().join("receipt.json")).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            receipt
        );
        assert_eq!(run.folder.path().read_dir().unwrap().count(), 2);
    }

    #[test]
    fn cancellation_inside_staging_withholds_the_file_and_removes_the_partial() {
        let tmp = tempfile::tempdir().unwrap();
        let root = Folder::open(tmp.path()).unwrap();
        let run = RunDirectory::create(&root).unwrap();
        let (tx, signal) = tokio::sync::watch::channel(false);
        let result = run.publish("snapshot.json", Some(&signal), |f| {
            f.write_all(b"capture")?;
            tx.send(true)?;
            Ok(())
        });
        assert!(result.unwrap_err().is::<Cancelled>());
        assert_eq!(run.folder.path().read_dir().unwrap().count(), 0);
    }
    #[cfg(unix)]
    #[test]
    fn replaced_run_directory_cannot_receive_archives_or_receipts() {
        let tmp = tempfile::tempdir().unwrap();
        let root = Folder::open(tmp.path()).unwrap();
        let run = RunDirectory::create(&root).unwrap();
        let path = run.folder.path();
        let moved = path.with_extension("moved");
        let publication = run.publish("database.dump", None, |f| {
            f.write_all(b"archive")?;
            std::fs::rename(path, &moved)?;
            std::fs::create_dir(path)?;
            Ok(())
        });
        assert!(publication.is_err());
        assert!(
            run.json("receipt.json", &json!({"phase":"failed"}), None)
                .is_err()
        );
        assert_eq!(path.read_dir().unwrap().count(), 0);
        assert_eq!(moved.read_dir().unwrap().count(), 0);
    }
}
