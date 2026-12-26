//! Small filesystem helpers shared across modules.

use std::io;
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

/// Write `bytes` to `path` via a temporary sibling and atomic replace.
pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = sibling_path(path, "write");
    if let Err(e) = std::fs::write(&tmp, bytes) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = replace_file(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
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
}
