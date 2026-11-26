use crate::{Error, ProfileStore, SavedProfile, SelectedCa};
use datastratum_core::ProfileFields;
use datastratum_credentials::CredentialRef;
use rusqlite::{Connection, Transaction, TransactionBehavior};
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Hold this value until the native write has returned and adoption is
/// committed (or abandoned). Its OS lock is released if the process exits.
pub struct NativeReservation {
    database: PathBuf,
    reference: CredentialRef,
    _owner: File,
}

impl NativeReservation {
    pub fn reference(&self) -> CredentialRef {
        self.reference
    }
}

fn owner(database: &Path) -> Result<Option<File>, Error> {
    let mut path = database.as_os_str().to_os_string();
    path.push(".native.lock");
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(_)) => Err(Error::Storage),
    }
}

fn retire_abandoned(tx: &Transaction<'_>) -> Result<(), Error> {
    tx.execute(
        "INSERT INTO retired_native(reference,pending) SELECT reference,1 FROM reserved_native",
        [],
    )?;
    tx.execute("DELETE FROM reserved_native", [])?;
    Ok(())
}

pub(super) fn contains(db: &Connection, reference: CredentialRef) -> Result<bool, Error> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM reserved_native WHERE reference=?1)",
        [reference.to_string()],
        |row| row.get(0),
    )?)
}

impl ProfileStore {
    pub fn reserve_native(&mut self) -> Result<NativeReservation, Error> {
        let owner = owner(&self.path)?.ok_or(Error::ReservationBusy)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        retire_abandoned(&tx)?;
        let reference = format!("native:{}", Uuid::new_v4());
        let inserted = tx.execute(
            "INSERT INTO reserved_native(reference) SELECT ?1
            WHERE NOT EXISTS(SELECT 1 FROM connection_profile WHERE native_ref=?1 UNION ALL
                             SELECT 1 FROM retired_native WHERE reference=?1)",
            [&reference],
        )?;
        if inserted != 1 {
            return Err(Error::CredentialInUse);
        }
        let reference = reference.parse().map_err(|_| Error::Corrupt)?;
        tx.commit()?;
        Ok(NativeReservation {
            database: self.path.clone(),
            reference,
            _owner: owner,
        })
    }

    pub fn save_reserved(
        &mut self,
        expected: Option<(Uuid, u32)>,
        fields: ProfileFields,
        reservation: &NativeReservation,
    ) -> Result<SavedProfile, Error> {
        self.save_reserved_with_ca(expected, fields, reservation, None)
    }

    pub fn save_reserved_with_ca(
        &mut self,
        expected: Option<(Uuid, u32)>,
        fields: ProfileFields,
        reservation: &NativeReservation,
        selected: Option<&SelectedCa>,
    ) -> Result<SavedProfile, Error> {
        if reservation.database != self.path {
            return Err(Error::CredentialTarget);
        }
        self.save_inner(
            expected,
            fields,
            Some(reservation.reference),
            true,
            selected,
        )
    }

    /// Use only if the vault was never called or definitively did not write
    /// (for example, create-only found a pre-existing item). A collision must
    /// never enqueue deletion of that other item. Keep a revoked tombstone.
    pub fn discard_unwritten(&mut self, reservation: &NativeReservation) -> Result<(), Error> {
        if reservation.database != self.path {
            return Err(Error::CredentialTarget);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let reference = reservation.reference.to_string();
        let removed = tx.execute(
            "DELETE FROM reserved_native WHERE reference=?1",
            [&reference],
        )?;
        if removed != 1 {
            return Err(Error::NotFound);
        }
        tx.execute(
            "INSERT INTO retired_native(reference,pending) VALUES(?1,0)",
            [&reference],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(super) fn recover_reservations(&self) -> Result<(), Error> {
        let pending: bool =
            self.db
                .query_row("SELECT EXISTS(SELECT 1 FROM reserved_native)", [], |row| {
                    row.get(0)
                })?;
        if pending && let Some(_owner) = owner(&self.path)? {
            // No live writer holds the reserve → OS write → adoption lock.
            let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
            retire_abandoned(&tx)?;
            tx.commit()?;
        }
        Ok(())
    }
}
