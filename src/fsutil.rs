//! Small filesystem helpers shared across modules.

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

fn sibling_path(path: &Path, tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nonce = COUNTER.fetch_add(1, Ordering::Relaxed);
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("tmp");
    path.with_file_name(format!(".{name}.{tag}.{}.{nonce}.tmp", std::process::id()))
}

/// Rename `tmp` over `dest`, replacing an existing regular file.
///
/// On platforms where rename refuses to replace an existing destination
/// (notably Windows), the old destination is moved aside first and restored
/// if the replacement rename fails, so a failed write never destroys the
/// previous valid file.
pub(crate) fn replace_file(tmp: &Path, dest: &Path) -> io::Result<()> {
    match std::fs::rename(tmp, dest) {
        Ok(()) => return Ok(()),
        Err(first) => match std::fs::symlink_metadata(dest) {
            Ok(meta) if meta.file_type().is_file() => {}
            _ => return Err(first),
        },
    }

    let backup = sibling_path(dest, "old");
    std::fs::rename(dest, &backup)?;
    match std::fs::rename(tmp, dest) {
        Ok(()) => {
            let _ = std::fs::remove_file(&backup);
            Ok(())
        }
        Err(e) => {
            let _ = std::fs::rename(&backup, dest);
            Err(e)
        }
    }
}

/// Write `bytes` to `path` via an exclusively created temporary sibling and
/// atomic replace. Existing file permissions are preserved.
pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let permissions = std::fs::metadata(path)
        .ok()
        .map(|metadata| metadata.permissions());
    let mut tmp = sibling_path(path, "write");
    let mut file = {
        let mut last_error = None;
        let mut opened = None;
        for _ in 0..32 {
            match OpenOptions::new().write(true).create_new(true).open(&tmp) {
                Ok(file) => {
                    opened = Some(file);
                    break;
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    last_error = Some(error);
                    tmp = sibling_path(path, "write");
                }
                Err(error) => return Err(error),
            }
        }
        match opened {
            Some(file) => file,
            None => {
                return Err(last_error.unwrap_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "could not create a unique temporary file",
                    )
                }));
            }
        }
    };
    if let Err(error) = file.write_all(bytes) {
        drop(file);
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    drop(file);
    if let Some(perms) = permissions
        && let Err(error) = std::fs::set_permissions(&tmp, perms)
    {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    if let Err(error) = replace_file(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replace_file_overwrites_and_cleans_up_backups() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("state.txt");
        std::fs::write(&dest, b"old").unwrap();
        let tmp = dir.path().join("new.tmp");
        std::fs::write(&tmp, b"new").unwrap();
        replace_file(&tmp, &dest).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"new");
        assert!(!tmp.exists());
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".old."))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn replace_file_does_not_delete_directories() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("adir");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("keep"), b"x").unwrap();
        let tmp = dir.path().join("tmpfile");
        std::fs::write(&tmp, b"new").unwrap();
        assert!(replace_file(&tmp, &dest).is_err());
        assert!(dest.join("keep").is_file());
        assert!(tmp.is_file());
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_preserves_existing_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("private.conf");
        std::fs::write(&path, b"old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        atomic_write(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn atomic_write_creates_and_replaces_regular_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.txt");
        atomic_write(&path, b"first").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
        atomic_write(&path, b"second").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"second");
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }
}
