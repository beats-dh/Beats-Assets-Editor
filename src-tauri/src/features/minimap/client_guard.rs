// Refuse to write into a client folder while that client is running (it keeps
// its own copy of the markers / map in memory and would overwrite or ignore
// our files). Shared by the marker save and the Cyclopedia commit pipeline.

use std::path::{Path, PathBuf};

/// Executable names shipped in `<client>/bin` that identify a running client.
/// `QtWebEngineProcess.exe` is skipped: it is a generic Qt helper that other
/// Qt applications run under the same name.
#[cfg(windows)]
fn client_executables(tibia_path: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(tibia_path.join("bin")) else {
        return Vec::new();
    };
    entries.flatten().filter_map(|e| e.file_name().to_str().map(str::to_ascii_lowercase)).filter(|name| name.ends_with(".exe") && !name.starts_with("qtwebengine")).collect()
}

/// Running process image names (lower-case) from `tasklist /FO CSV /NH`.
#[cfg(windows)]
fn running_process_names() -> Result<Vec<String>, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let output = std::process::Command::new("tasklist")
        .args(["/FO", "CSV", "/NH"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Could not check whether the Tibia client is running (tasklist failed: {})", e))?;
    if !output.status.success() {
        return Err(format!("Could not check whether the Tibia client is running (tasklist exited with {})", output.status));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(text
        .lines()
        .filter_map(|line| {
            // "Image Name","PID","Session Name","Session#","Mem Usage"
            let rest = line.trim().strip_prefix('"')?;
            let end = rest.find('"')?;
            Some(rest[..end].to_ascii_lowercase())
        })
        .collect())
}

/// Validate a client folder before writing into it: non-empty, absolute, an
/// existing directory with a `bin/` or `assets/` subfolder. Keeps a bad or
/// empty path from writing relative to the process' working directory.
pub fn ensure_client_folder(tibia_path: &str) -> Result<PathBuf, String> {
    let trimmed = tibia_path.trim();
    if trimmed.is_empty() {
        return Err("The Tibia client folder is not configured".to_string());
    }
    let root = PathBuf::from(trimmed);
    if !root.is_absolute() {
        return Err(format!("The Tibia client folder must be an absolute path: {}", trimmed));
    }
    if !root.is_dir() {
        return Err(format!("The Tibia client folder does not exist: {}", root.display()));
    }
    if !root.join("bin").is_dir() && !root.join("assets").is_dir() {
        return Err(format!("{} does not look like a Tibia client folder (no bin/ or assets/)", root.display()));
    }
    Ok(root)
}

/// `Err` with a user-facing message when one of the client's executables is
/// running (Windows). On other platforms the check is skipped. Matching is by
/// image name only, so an unrelated process with the same name (e.g. a generic
/// `client.exe`) also blocks the save; the error names the matched process.
pub fn ensure_client_not_running(tibia_path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        let exes = client_executables(tibia_path);
        if exes.is_empty() {
            return Ok(());
        }
        let running = running_process_names()?;
        let mut hits: Vec<&String> = exes.iter().filter(|exe| running.contains(exe)).collect();
        hits.sort();
        hits.dedup();
        if !hits.is_empty() {
            let names: Vec<&str> = hits.iter().map(|s| s.as_str()).collect();
            return Err(format!("The Tibia client is running ({}). Close it before saving.", names.join(", ")));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = tibia_path;
        Ok(())
    }
}
