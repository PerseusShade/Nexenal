use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

pub fn git_prefix(dir: &Path) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--show-prefix"])
        .output()
        .map_err(|e| format!("Failed to invoke git: {}", e))?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            "Not a git repository".to_string()
        } else {
            stderr
        });
    }

    Ok(String::from_utf8_lossy(&out.stdout)
        .trim()
        .replace('\\', "/"))
}

pub fn changed_files_since(dir: &Path, git_ref: &str) -> Result<Vec<String>, String> {
    let prefix = git_prefix(dir)?;
    let mut files = BTreeSet::new();

    let diff_out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["diff", "--name-only", git_ref, "--", "."])
        .output()
        .map_err(|e| format!("Failed to run git diff: {}", e))?;

    if !diff_out.status.success() {
        let stderr = String::from_utf8_lossy(&diff_out.stderr).trim().to_string();
        return Err(format!("git diff failed for ref '{}': {}", git_ref, stderr));
    }

    for line in String::from_utf8_lossy(&diff_out.stdout).lines() {
        if let Some(rel) = strip_git_prefix(line, &prefix) {
            files.insert(rel);
        }
    }

    let untracked_out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["ls-files", "--others", "--exclude-standard"])
        .output()
        .map_err(|e| format!("Failed to run git ls-files: {}", e))?;

    if untracked_out.status.success() {
        for line in String::from_utf8_lossy(&untracked_out.stdout).lines() {
            let trimmed = line.trim().replace('\\', "/");
            if !trimmed.is_empty() {
                files.insert(trimmed);
            }
        }
    }

    Ok(files.into_iter().collect())
}

pub fn staged_files(dir: &Path) -> Result<Vec<String>, String> {
    let prefix = git_prefix(dir)?;
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["diff", "--cached", "--name-only", "--diff-filter=ACMR", "--", "."])
        .output()
        .map_err(|e| format!("Failed to run git diff --cached: {}", e))?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("git diff --cached failed: {}", stderr));
    }

    let mut files = BTreeSet::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if let Some(rel) = strip_git_prefix(line, &prefix) {
            files.insert(rel);
        }
    }

    Ok(files.into_iter().collect())
}

pub fn strip_git_prefix(raw_path: &str, prefix: &str) -> Option<String> {
    let norm = raw_path.trim().trim_matches('"').replace('\\', "/");
    if norm.is_empty() {
        return None;
    }
    if prefix.is_empty() {
        Some(norm)
    } else {
        norm.strip_prefix(prefix).map(|s| s.to_string())
    }
}
