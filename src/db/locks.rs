use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

use super::DbError;

// Keep the lock on a separate inode across the atomic database replacement.
// A lock file stays in place after use so waiters always lock the same inode.
fn lock_file(path: &Path) -> io::Result<File> {
    let mut name = fs::canonicalize(path)?.into_os_string();
    name.push(".chron-lock");
    let path = PathBuf::from(name);
    let mut options = OpenOptions::new();
    options
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = match options.open(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => options
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)?,
        result => result?,
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid Chron lock file",
        ));
    }
    Ok(file)
}

fn lock_error(error: TryLockError) -> DbError {
    match error {
        TryLockError::WouldBlock => DbError::Conflict(
            "Database is in use. Stop Chron and finish other database commands, then retry.".into(),
        ),
        TryLockError::Error(error) => error.into(),
    }
}

pub(super) fn shared(path: &Path) -> Result<File, DbError> {
    let file = lock_file(path)?;
    file.try_lock_shared().map_err(lock_error)?;
    Ok(file)
}

pub(super) fn shared_source(path: &Path) -> Result<Option<File>, DbError> {
    match shared(path) {
        // A restore can read a snapshot from read-only media; conversion requires a writable directory.
        Err(DbError::Io(error))
            if error.raw_os_error() == Some(libc::EROFS)
                || error.kind() == io::ErrorKind::PermissionDenied =>
        {
            Ok(None)
        }
        result => result.map(Some),
    }
}

pub(super) fn exclusive(path: &Path) -> Result<File, DbError> {
    let file = lock_file(path)?;
    file.try_lock().map_err(lock_error)?;
    if fs::metadata(path)?.nlink() != 1 {
        return Err(DbError::Invalid(
            "Cannot convert a database with multiple hard links".into(),
        ));
    }
    Ok(file)
}
