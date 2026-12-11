use anyhow::{Context, Result};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Write `contents` to `path` atomically: write to a temporary file in the same
/// directory and then rename it over the destination. This prevents leaving a
/// truncated/corrupt file behind if the process dies mid-write (the rename is
/// atomic on the same filesystem, on both Unix and Windows).
pub fn write_atomic(path: &Path, contents: &[u8]) -> Result<()> {
    write_atomic_impl(path, contents, false)
}

/// [`write_atomic`] that also flushes the temp file to disk before the rename,
/// so after a power loss the destination holds either the old or the complete
/// new bytes (never a renamed file whose data never reached the disk). Use it
/// for files another file starts referencing (written first, then the
/// reference).
pub fn write_atomic_durable(path: &Path, contents: &[u8]) -> Result<()> {
    write_atomic_impl(path, contents, true)
}

/// Flush an already written file's data to disk.
pub fn sync_file(path: &Path) -> Result<()> {
    fs::OpenOptions::new().write(true).open(path).and_then(|f| f.sync_all()).with_context(|| format!("Failed to flush {:?} to disk", path))
}

fn write_atomic_impl(path: &Path, contents: &[u8], durable: bool) -> Result<()> {
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("output");
    // Unique suffix (pid + atomic counter) so two concurrent writes to the same
    // destination don't share one temp file and interleave into corrupt bytes.
    let unique = format!("{}.{}", std::process::id(), TMP_COUNTER.fetch_add(1, Ordering::Relaxed));
    let tmp_path: PathBuf = match path.parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(dir) => dir.join(format!(".{}.{}.tmp", file_name, unique)),
        None => PathBuf::from(format!(".{}.{}.tmp", file_name, unique)),
    };

    let written = if durable {
        fs::File::create(&tmp_path).and_then(|mut f| {
            f.write_all(contents)?;
            f.sync_all()
        })
    } else {
        fs::write(&tmp_path, contents)
    };
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp_path);
        return Err(e).with_context(|| format!("Failed to write temp file {:?}", tmp_path));
    }

    if let Err(e) = fs::rename(&tmp_path, path) {
        // Best-effort cleanup so a failed save doesn't leave the temp behind.
        let _ = fs::remove_file(&tmp_path);
        return Err(e).with_context(|| format!("Failed to atomically replace {:?}", path));
    }

    Ok(())
}
