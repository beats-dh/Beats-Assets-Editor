// Shared write path of the Cyclopedia map (edit commit, replace from .otmm,
// restore): open the client's active map (catalog + map.dat), write
// content-addressed tile files, commit a new `map-<sha256>.dat` with a backup
// and repoint the catalog's `map` entry, list and restore backups.
//
// Commit point = the catalog rewrite (atomic, textual: only the map file name
// changes, CRLF/formatting kept). Everything written before it (tiles, the new
// map.dat, the backup) is unreferenced until then and flushed to disk before
// it; on failure the files this run created are removed again. Existing asset
// files are never overwritten: tile names carry the SHA-256 of their BMP, so an
// existing name already holds the same content and is reused.
//
// Map writes (commit, replace, restore) are serialized by a process-wide lock,
// and the commit point re-reads the catalog: it is refused when the catalog's
// map moved on meanwhile, and any other change to the catalog (sprite import,
// dat merge) is kept.
//
// Backup layout (`<client>/canary-studio-backups/<kind>-<unix>/`):
// `catalog-content.json` (the catalog before the change), `assets/<old map.dat>`
// and `assets/<every replaced or dropped file>`, `manifest.json`.

use crate::core::fs_util::{sync_file, write_atomic_durable};
use crate::core::lzma::{compress_cip, decompress_cip};
use crate::core::protobuf::map::Map;
use crate::features::minimap::client_guard::{ensure_client_folder, ensure_client_not_running};
use crate::features::minimap::parsers::cip_bmp::{decode_bmp, encode_bmp, tile_hash};
use crate::features::minimap::parsers::mapdat::{self, Slot, TileKind};
use anyhow::{ensure, Context};
use image::RgbaImage;
use prost::Message;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, TryLockError};

/// Serializes the map writes of this process (commit, replace, restore).
static WRITE_LOCK: Mutex<()> = Mutex::new(());

/// Take the map write lock, or refuse while another map write runs (a second
/// write on the same base would be stale anyway).
fn lock_writes() -> Result<MutexGuard<'static, ()>, String> {
    match WRITE_LOCK.try_lock() {
        Ok(guard) => Ok(guard),
        // A panic in an earlier write leaves nothing to protect: the lock
        // guards no data, and every write re-reads the client's files.
        Err(TryLockError::Poisoned(e)) => Ok(e.into_inner()),
        Err(TryLockError::WouldBlock) => Err("Another Cyclopedia map save is still running. Wait for it to finish and try again.".to_string()),
    }
}

/// Folder (inside the client folder) that holds the backups.
pub const BACKUP_DIR: &str = "canary-studio-backups";
/// Event carrying [`Progress`] while a commit / replace runs.
pub const PROGRESS_EVENT: &str = "minimap://commit-progress";

/// Progress of a long write (`stage` is a stable machine name).
#[derive(Debug, Clone, serde::Serialize)]
pub struct Progress {
    pub stage: &'static str,
    pub done: usize,
    pub total: usize,
}

/// Progress callback used by the pipelines (the commands forward it as an event).
pub type ProgressFn<'a> = &'a (dyn Fn(Progress) + Sync);

/// Report `stage` at `done / total`.
pub fn report(progress: ProgressFn, stage: &'static str, done: usize, total: usize) {
    progress(Progress {
        stage,
        done,
        total,
    });
}

/// Kind of a backup (directory prefix and manifest `kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackupKind {
    Edit,
    Replace,
}

impl BackupKind {
    fn name(self) -> &'static str {
        match self {
            BackupKind::Edit => "edit",
            BackupKind::Replace => "replace",
        }
    }
}

/// A file swapped for a new one.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Replaced {
    pub old: String,
    pub new: String,
}

/// What a write changed in `assets/` (besides the map.dat).
#[derive(Debug, Default)]
pub struct Changes {
    /// New file names now referenced by the map (created or reused).
    pub written: Vec<String>,
    /// Referenced files swapped for new ones.
    pub replaced: Vec<Replaced>,
    /// Files no longer referenced (and not replaced by a file of the same slot).
    pub dropped: Vec<String>,
}

/// Result of a commit / replace.
#[derive(Debug, serde::Serialize)]
pub struct CommitResult {
    pub new_map_file: String,
    pub written: Vec<String>,
    pub replaced: Vec<Replaced>,
    pub dropped: Vec<String>,
    pub backup_dir: String,
}

/// The client's active map, read for a write. Holds the map write lock until
/// dropped.
pub struct ClientMap {
    pub root: PathBuf,
    pub assets: PathBuf,
    pub map_file: String,
    pub map: Map,
    _lock: MutexGuard<'static, ()>,
}

/// `"<name>"` as it appears in the catalog JSON.
fn quoted(name: &str) -> String {
    format!("\"{}\"", name)
}

/// The catalog's `map` file name, required to be present and to occur exactly
/// once in the text (so the textual repoint can't touch anything else).
fn unique_map_entry(catalog: &str) -> Result<String, String> {
    let file = mapdat::catalog_map_file(catalog).map_err(|e| format!("Failed to read catalog-content.json: {:#}", e))?.ok_or_else(|| "catalog-content.json has no 'map' entry".to_string())?;
    let count = catalog.matches(&quoted(&file)).count();
    if count != 1 {
        return Err(format!("The map file name {} occurs {} times in catalog-content.json (expected once)", file, count));
    }
    Ok(file)
}

fn read_catalog(assets: &Path) -> Result<String, String> {
    let path = assets.join("catalog-content.json");
    std::fs::read_to_string(&path).map_err(|e| format!("Failed to read {}: {}", path.display(), e))
}

/// Take the map write lock, validate the client folder, refuse while the
/// client runs and read the active map.dat (named by the catalog).
pub fn open_client_map(tibia_path: &str) -> Result<ClientMap, String> {
    let lock = lock_writes()?;
    let root = ensure_client_folder(tibia_path)?;
    ensure_client_not_running(&root)?;
    let assets = root.join("assets");
    let map_file = unique_map_entry(&read_catalog(&assets)?)?;
    let map = mapdat::load_map_dat(&assets.join(&map_file)).map_err(|e| format!("{:#}", e))?;
    Ok(ClientMap {
        root,
        assets,
        map_file,
        map,
        _lock: lock,
    })
}

/// Read and decode a referenced tile / mask file (a bare file name in `assets/`).
pub fn read_tile(assets: &Path, name: &str) -> anyhow::Result<RgbaImage> {
    ensure!(mapdat::is_plain_file_name(name), "Invalid asset file name {:?} in map.dat", name);
    let path = assets.join(name);
    let packed = std::fs::read(&path).with_context(|| format!("Failed to read {}", path.display()))?;
    let bmp = decompress_cip(&packed).with_context(|| format!("Failed to decompress {}", name))?;
    decode_bmp(&bmp).with_context(|| format!("Failed to decode {}", name))
}

/// Encode a tile, name it after the SHA-256 of its BMP and write it unless a
/// file of that name exists (same content). Returns (name, created).
pub fn store_tile(assets: &Path, kind: TileKind, scale: u32, slot: &Slot, img: &RgbaImage) -> anyhow::Result<(String, bool)> {
    let bmp = encode_bmp(img)?;
    let name = mapdat::tile_file_name(kind, scale, slot.x, slot.y, slot.z, &tile_hash(&bmp));
    let path = assets.join(&name);
    if path.is_file() {
        return Ok((name, false));
    }
    let packed = compress_cip(&bmp)?;
    ensure!(decompress_cip(&packed)? == bmp, "CIP round trip failed for {}", name);
    write_atomic_durable(&path, &packed)?;
    Ok((name, true))
}

/// Best-effort removal of files this run created (before the commit point
/// nothing references them).
pub fn remove_created(assets: &Path, created: &[String]) {
    for name in created {
        if let Err(e) = std::fs::remove_file(assets.join(name)) {
            log::warn!("Could not remove {} after a failed map write: {}", name, e);
        }
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// A fresh `<kind>-<unix>[-n]` backup folder.
fn new_backup_dir(root: &Path, kind: BackupKind, created: u64) -> anyhow::Result<PathBuf> {
    let base = root.join(BACKUP_DIR);
    for n in 0..1000u32 {
        let name = if n == 0 {
            format!("{}-{}", kind.name(), created)
        } else {
            format!("{}-{}-{}", kind.name(), created, n)
        };
        let dir = base.join(name);
        if !dir.exists() {
            std::fs::create_dir_all(dir.join("assets")).with_context(|| format!("Failed to create {}", dir.display()))?;
            return Ok(dir);
        }
    }
    anyhow::bail!("No free backup folder name in {}", base.display())
}

/// Write `map` as the new active map: new `map-<sha256>.dat`, backup, then
/// the catalog repoint (commit point). Every file name the new map references
/// that the old one did not must exist in `assets/`.
pub fn commit_map(cm: &ClientMap, map: &Map, kind: BackupKind, changes: Changes) -> Result<CommitResult, String> {
    let bytes = mapdat::encode_map_dat(map);
    let new_map_file = format!("map-{}.dat", tile_hash(&bytes));
    if new_map_file == cm.map_file {
        return Err("Nothing to save: the map is unchanged".to_string());
    }
    let reparsed = Map::decode(bytes.as_slice()).map_err(|e| format!("The new map.dat does not decode: {}", e))?;
    if reparsed.resource_files.len() != map.resource_files.len() {
        return Err("The new map.dat does not decode to the same resources".to_string());
    }
    let old_names: HashSet<&str> = cm.map.resource_files.iter().filter_map(|f| f.file_name.as_deref()).collect();
    for name in map.resource_files.iter().filter_map(|f| f.file_name.as_deref()).filter(|n| !old_names.contains(n)) {
        if !mapdat::is_plain_file_name(name) || !cm.assets.join(name).is_file() {
            return Err(format!("The new map.dat references a missing file: {}", name));
        }
    }

    let map_path = cm.assets.join(&new_map_file);
    let map_created = !map_path.is_file();
    if map_created {
        write_atomic_durable(&map_path, &bytes).map_err(|e| format!("Failed to write {}: {:#}", new_map_file, e))?;
    }
    let result = backup_and_repoint(cm, kind, &new_map_file, changes);
    if result.is_err() && map_created {
        remove_created(&cm.assets, std::slice::from_ref(&new_map_file));
    }
    result
}

/// Copy `src` to `dest` and flush the copy to disk.
fn copy_durable(src: &Path, dest: &Path) -> anyhow::Result<()> {
    std::fs::copy(src, dest)?;
    sync_file(dest)
}

/// Write the backup folder of a commit: the catalog text being replaced, the
/// old map.dat, every replaced / dropped file and the manifest (all flushed).
fn write_backup(dir: &Path, cm: &ClientMap, catalog: &str, kind: BackupKind, created: u64, new_map_file: &str, changes: &Changes) -> anyhow::Result<()> {
    write_atomic_durable(&dir.join("catalog-content.json"), catalog.as_bytes()).context("Failed to back up catalog-content.json")?;
    let mut saved = HashSet::new();
    let old_files = std::iter::once(cm.map_file.as_str()).chain(changes.replaced.iter().map(|r| r.old.as_str())).chain(changes.dropped.iter().map(String::as_str));
    for name in old_files {
        // Names come from map.dat: never let one escape `assets/` or the backup.
        ensure!(mapdat::is_plain_file_name(name), "Invalid asset file name {:?} in map.dat", name);
        let src = cm.assets.join(name);
        if !saved.insert(name) || !src.is_file() {
            continue;
        }
        copy_durable(&src, &dir.join("assets").join(name)).with_context(|| format!("Failed to back up {}", name))?;
    }
    let manifest = serde_json::json!({
        "kind": kind.name(),
        "created": created,
        "old_map": cm.map_file,
        "new_map": new_map_file,
        "replaced": changes.replaced,
        "dropped": changes.dropped,
        "written": changes.written,
    });
    write_atomic_durable(&dir.join("manifest.json"), &serde_json::to_vec_pretty(&manifest)?).context("Failed to write manifest.json")
}

fn backup_and_repoint(cm: &ClientMap, kind: BackupKind, new_map_file: &str, changes: Changes) -> Result<CommitResult, String> {
    // The pipeline may have run for a while: the client may have started and
    // another tool may have changed the catalog since `open_client_map`.
    ensure_client_not_running(&cm.root)?;
    let catalog = read_catalog(&cm.assets)?;
    let current_map = unique_map_entry(&catalog)?;
    if current_map != cm.map_file {
        return Err(format!("stale: the client's map changed to {} while saving (the save started from {}). Reload the map and redo the edits.", current_map, cm.map_file));
    }
    let created = unix_now();
    let dir = new_backup_dir(&cm.root, kind, created).map_err(|e| format!("{:#}", e))?;
    let committed = write_backup(&dir, cm, &catalog, kind, created, new_map_file, &changes)
        .map_err(|e| format!("Backup failed: {:#}", e))
        .and_then(|()| repoint_catalog(&cm.assets, &catalog, &cm.map_file, new_map_file));
    if let Err(e) = committed {
        // Not committed: a backup of a map that never became active would list
        // as restorable.
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e);
    }
    Ok(CommitResult {
        new_map_file: new_map_file.to_string(),
        written: changes.written,
        replaced: changes.replaced,
        dropped: changes.dropped,
        backup_dir: dir.to_string_lossy().to_string(),
    })
}

/// Atomically rewrite `catalog` with its `map` entry pointing at `new_map`
/// (textual replace of the unique quoted old name; nothing else changes).
fn repoint_catalog(assets: &Path, catalog: &str, old_map: &str, new_map: &str) -> Result<(), String> {
    if !mapdat::is_plain_file_name(new_map) {
        return Err(format!("Invalid map file name {:?}", new_map));
    }
    if catalog.matches(&quoted(old_map)).count() != 1 {
        return Err(format!("The map file name {} does not occur exactly once in catalog-content.json", old_map));
    }
    let updated = catalog.replacen(&quoted(old_map), &quoted(new_map), 1);
    let check = mapdat::catalog_map_file(&updated).map_err(|e| format!("The updated catalog is invalid: {:#}", e))?;
    if check.as_deref() != Some(new_map) {
        return Err("The updated catalog does not point at the new map".to_string());
    }
    let path = assets.join("catalog-content.json");
    write_atomic_durable(&path, updated.as_bytes()).map_err(|e| format!("Failed to write {}: {:#}", path.display(), e))
}

// ── Backups ────────────────────────────────────────────────────────────────

/// One backup folder.
#[derive(Debug, serde::Serialize)]
pub struct BackupInfo {
    pub name: String,
    /// `gate`, `edit`, `replace` (or the folder-name prefix of an unknown kind).
    pub kind: String,
    /// Unix seconds.
    pub created: u64,
    pub old_map: Option<String>,
    pub new_map: Option<String>,
    /// Files saved under `assets/` (old map.dat + replaced/dropped files).
    pub files: Vec<String>,
}

/// Kind of a backup folder without a manifest `kind` (the F3 gate layout).
fn kind_from_name(name: &str) -> String {
    if name.starts_with("cyclopedia-gate-") {
        return "gate".to_string();
    }
    name.split('-').next().unwrap_or(name).to_string()
}

fn read_backup(dir: &Path, name: &str) -> Option<BackupInfo> {
    if !dir.join("catalog-content.json").is_file() {
        return None;
    }
    let manifest: serde_json::Value = std::fs::read(dir.join("manifest.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(serde_json::Value::Null);
    let text = |key: &str| manifest.get(key).and_then(|v| v.as_str()).map(str::to_string);
    let mut files: Vec<String> = std::fs::read_dir(dir.join("assets")).map(|it| it.flatten().filter_map(|e| e.file_name().to_str().map(str::to_string)).collect()).unwrap_or_default();
    files.sort();
    let created = manifest
        .get("created")
        .and_then(|v| v.as_u64())
        .or_else(|| std::fs::metadata(dir).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()))
        .unwrap_or(0);
    Some(BackupInfo {
        name: name.to_string(),
        kind: text("kind").unwrap_or_else(|| kind_from_name(name)),
        created,
        old_map: text("old_map"),
        new_map: text("new_map"),
        files,
    })
}

/// Restorable backups (folders with a `catalog-content.json`), newest first.
pub fn list_backups(root: &Path) -> Result<Vec<BackupInfo>, String> {
    let base = root.join(BACKUP_DIR);
    let entries = match std::fs::read_dir(&base) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("Failed to read {}: {}", base.display(), e)),
    };
    let mut out: Vec<BackupInfo> = entries.flatten().filter(|e| e.path().is_dir()).filter_map(|e| e.file_name().to_str().and_then(|name| read_backup(&e.path(), name))).collect();
    out.sort_by(|a, b| b.created.cmp(&a.created).then_with(|| b.name.cmp(&a.name)));
    Ok(out)
}

/// Make the map of backup `name` active again: copy back the backed-up files
/// that are missing from `assets/`, then point the catalog's `map` entry at
/// the backup's map (only that entry changes, so later catalog edits by other
/// tools are kept; with none, the catalog becomes byte-identical to the
/// backup's). Idempotent. Returns the restored map file name.
pub fn restore_backup(tibia_path: &str, name: &str) -> Result<String, String> {
    let _lock = lock_writes()?;
    let root = ensure_client_folder(tibia_path)?;
    ensure_client_not_running(&root)?;
    if !mapdat::is_plain_file_name(name) {
        return Err(format!("Invalid backup name {:?}", name));
    }
    let dir = root.join(BACKUP_DIR).join(name);
    let saved_catalog = std::fs::read_to_string(dir.join("catalog-content.json")).map_err(|e| format!("Backup {} has no readable catalog-content.json: {}", name, e))?;
    let target = mapdat::catalog_map_file(&saved_catalog).map_err(|e| format!("Backup catalog is invalid: {:#}", e))?.ok_or_else(|| "Backup catalog has no 'map' entry".to_string())?;

    let assets = root.join("assets");
    let saved_assets = dir.join("assets");
    if saved_assets.is_dir() {
        let entries = std::fs::read_dir(&saved_assets).map_err(|e| format!("Failed to read {}: {}", saved_assets.display(), e))?;
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(file) = file_name.to_str().filter(|n| mapdat::is_plain_file_name(n)) else {
                continue;
            };
            let dest = assets.join(file);
            if dest.exists() {
                continue;
            }
            let bytes = std::fs::read(entry.path()).map_err(|e| format!("Failed to read {}: {}", entry.path().display(), e))?;
            write_atomic_durable(&dest, &bytes).map_err(|e| format!("Failed to restore {}: {:#}", file, e))?;
        }
    }
    let map = mapdat::load_map_dat(&assets.join(&target)).map_err(|e| format!("The backup's map.dat is not usable: {:#}", e))?;
    // A missing subarea mask makes the client report corrupted assets; a
    // missing minimap/satellite tile only renders empty.
    for file in &map.resource_files {
        let file_name = file.file_name.as_deref().unwrap_or_default();
        if mapdat::is_plain_file_name(file_name) && assets.join(file_name).is_file() {
            continue;
        }
        if TileKind::of(file) == TileKind::Subarea {
            return Err(format!("The backup's map.dat references a missing subarea file: {}", file_name));
        }
        log::warn!("Restored map {} references a missing tile {}", target, file_name);
    }

    let current = read_catalog(&assets)?;
    let current_map = unique_map_entry(&current)?;
    if current_map == target {
        return Ok(target);
    }
    repoint_catalog(&assets, &current, &current_map, &target)?;
    Ok(target)
}
