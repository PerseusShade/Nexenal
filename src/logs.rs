use crate::cache::{CACHE_DIR, ensure_cache_dir};
use crate::output::{clean_windows_verbatim, strip_ansi};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_LOGS: usize = 20;

pub fn save(root: Option<&Path>, name: &str, raw: &str) -> Result<String, String> {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let dir = match root {
        Some(root) => {
            ensure_cache_dir(root)?;
            root.join(CACHE_DIR).join("logs")
        }
        None => std::env::temp_dir().join("nexenal-logs"),
    };
    fs::create_dir_all(&dir)
        .map_err(|e| format!("Failed to create '{}': {}", dir.display(), e))?;
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let safe: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .take(40)
        .collect();
    let file = format!(
        "{:014}-{}-{}-{}.log",
        millis,
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed),
        safe
    );
    let path = dir.join(file);
    fs::write(&path, strip_ansi(raw))
        .map_err(|e| format!("Failed to write '{}': {}", path.display(), e))?;
    prune(&dir);
    Ok(display_path(&path))
}

pub fn clear(root: &Path) -> Result<bool, String> {
    let dir = root.join(CACHE_DIR).join("logs");
    if !dir.exists() {
        return Ok(false);
    }
    fs::remove_dir_all(&dir)
        .map_err(|e| format!("Failed to remove '{}': {}", dir.display(), e))?;
    Ok(true)
}

fn prune(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut logs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "log"))
        .collect();
    logs.sort();
    for old in logs.iter().rev().skip(MAX_LOGS) {
        let _ = fs::remove_file(old);
    }
}

fn display_path(path: &Path) -> String {
    let full = clean_windows_verbatim(path).replace('\\', "/");
    let here = std::env::current_dir()
        .and_then(|d| d.canonicalize())
        .map(|d| clean_windows_verbatim(&d).replace('\\', "/"))
        .unwrap_or_default();
    full.strip_prefix(&format!("{}/", here))
        .map(String::from)
        .unwrap_or(full)
}
