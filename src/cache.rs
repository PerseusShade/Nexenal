use crate::manifest::TaskDef;
use crate::matcher::{FilterMatcher, expand_globs, expand_globs_with_gitignore};
use crate::output::normalize_rel_path;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const CACHE_DIR: &str = ".nexenal";
pub const CACHE_FILE: &str = "cache.json";
const CACHE_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CacheEntry {
    pub hash: String,
    pub duration_ms: u128,
    pub updated_at_epoch: u64,
    pub input_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskCache {
    pub version: u32,
    #[serde(default)]
    pub entries: BTreeMap<String, CacheEntry>,
}

impl Default for TaskCache {
    fn default() -> Self {
        Self {
            version: CACHE_SCHEMA_VERSION,
            entries: BTreeMap::new(),
        }
    }
}

impl TaskCache {
    pub fn cache_path(root: &Path) -> PathBuf {
        root.join(CACHE_DIR).join(CACHE_FILE)
    }

    pub fn load(root: &Path) -> Self {
        let path = Self::cache_path(root);
        let Ok(raw) = fs::read_to_string(&path) else {
            return Self::default();
        };
        match serde_json::from_str::<Self>(&raw) {
            Ok(cache) if cache.version == CACHE_SCHEMA_VERSION => cache,
            _ => Self::default(),
        }
    }

    pub fn save(&self, root: &Path) -> Result<(), String> {
        let dir = root.join(CACHE_DIR);
        fs::create_dir_all(&dir)
            .map_err(|e| format!("Failed to create cache directory '{}': {}", dir.display(), e))?;

        let gitignore_path = dir.join(".gitignore");
        if !gitignore_path.exists() {
            let _ = fs::write(&gitignore_path, "*\n");
        }

        let target = dir.join(CACHE_FILE);
        let tmp = dir.join("cache.json.tmp");
        let payload = serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize cache: {}", e))?;
        fs::write(&tmp, payload)
            .map_err(|e| format!("Failed to write temp cache file: {}", e))?;
        if target.exists() {
            let _ = fs::remove_file(&target);
        }
        fs::rename(&tmp, &target)
            .map_err(|e| format!("Failed to commit cache file: {}", e))?;
        Ok(())
    }

    pub fn clear(root: &Path) -> Result<bool, String> {
        let path = Self::cache_path(root);
        if path.exists() {
            fs::remove_file(&path)
                .map_err(|e| format!("Failed to remove cache '{}': {}", path.display(), e))?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub fn is_hit(&self, task_name: &str, fingerprint: &str) -> bool {
        self.entries
            .get(task_name)
            .map(|e| e.hash == fingerprint)
            .unwrap_or(false)
    }

    pub fn record(&mut self, task_name: &str, hash: String, duration_ms: u128, input_count: usize) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        self.entries.insert(
            task_name.to_string(),
            CacheEntry {
                hash,
                duration_ms,
                updated_at_epoch: now,
                input_count,
            },
        );
    }
}

pub struct TaskFingerprint {
    pub hash: String,
    pub input_count: usize,
    pub outputs_present: bool,
}

pub fn compute_task_fingerprint(
    root: &Path,
    task_name: &str,
    task: &TaskDef,
    dep_hashes: &BTreeMap<String, String>,
    matcher: &FilterMatcher,
) -> Result<TaskFingerprint, String> {
    let input_files = if task.inputs.is_empty() {
        Vec::new()
    } else {
        expand_globs(root, &task.inputs, &[], matcher)?
    };

    let mut hashed_files: Vec<(String, [u8; 32])> = input_files
        .par_iter()
        .map(|path| -> Result<(String, [u8; 32]), String> {
            let rel = path.strip_prefix(root).unwrap_or(path);
            let rel_str = normalize_rel_path(rel);
            let bytes = fs::read(path)
                .map_err(|e| format!("Failed to hash input '{}': {}", rel_str, e))?;
            let digest = blake3::hash(&bytes);
            Ok((rel_str, *digest.as_bytes()))
        })
        .collect::<Result<Vec<_>, _>>()?;

    hashed_files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut hasher = blake3::Hasher::new();
    hasher.update(b"nexenal-cache-v1\0");
    hasher.update(task_name.as_bytes());
    hasher.update(b"\0cmd:");
    if let Some(ref cmd) = task.cmd {
        hasher.update(cmd.as_bytes());
    }
    hasher.update(b"\0builtin:");
    if let Some(ref builtin) = task.builtin {
        hasher.update(builtin.as_bytes());
    }
    hasher.update(b"\0cwd:");
    if let Some(ref cwd) = task.cwd {
        hasher.update(cwd.as_bytes());
    }
    hasher.update(b"\0parser:");
    if let Some(ref parser) = task.parser {
        hasher.update(parser.as_bytes());
    }
    hasher.update(b"\0env:");
    for (k, v) in &task.env {
        hasher.update(k.as_bytes());
        hasher.update(b"=");
        hasher.update(v.as_bytes());
        hasher.update(b"\0");
    }
    hasher.update(b"\0deps:");
    for (dep, dep_hash) in dep_hashes {
        hasher.update(dep.as_bytes());
        hasher.update(b"=");
        hasher.update(dep_hash.as_bytes());
        hasher.update(b"\0");
    }
    hasher.update(b"\0inputs:");
    for (rel, digest) in &hashed_files {
        hasher.update(rel.as_bytes());
        hasher.update(b":");
        hasher.update(digest);
        hasher.update(b"\0");
    }

    let outputs_present = verify_outputs_exist(root, &task.outputs, matcher);

    Ok(TaskFingerprint {
        hash: hasher.finalize().to_hex().to_string(),
        input_count: hashed_files.len(),
        outputs_present,
    })
}

fn verify_outputs_exist(root: &Path, outputs: &[String], matcher: &FilterMatcher) -> bool {
    if outputs.is_empty() {
        return true;
    }

    for pattern in outputs {
        let trimmed = pattern.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !trimmed.contains('*') && !trimmed.contains('?') && !trimmed.contains('[') {
            if !root.join(trimmed).exists() {
                return false;
            }
        } else {
            let empty_matcher = FilterMatcher::new(&[], &[]);
            let found_unfiltered = expand_globs_with_gitignore(
                root,
                &[trimmed.to_string()],
                &[],
                &empty_matcher,
                false,
            )
            .map(|v| !v.is_empty())
            .unwrap_or(false);
            let found_filtered = expand_globs(root, &[trimmed.to_string()], &[], matcher)
                .map(|v| !v.is_empty())
                .unwrap_or(false);
            if !found_unfiltered && !found_filtered {
                return false;
            }
        }
    }
    true
}
