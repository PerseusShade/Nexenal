use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

pub fn run_git<S: AsRef<str>>(dir: &Path, args: &[S]) -> Result<Vec<u8>, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args.iter().map(|a| a.as_ref()))
        .output()
        .map_err(|e| format!("Failed to invoke git: {}", e))?;

    if out.status.success() {
        return Ok(out.stdout);
    }
    let name = args
        .iter()
        .map(|a| a.as_ref())
        .find(|a| !a.starts_with('-'))
        .unwrap_or("command");
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    Err(if stderr.is_empty() {
        format!("git {} failed", name)
    } else {
        format!("git {} failed: {}", name, stderr)
    })
}

pub fn split_nul(raw: &[u8]) -> Vec<String> {
    raw.split(|b| *b == 0)
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8_lossy(part).into_owned())
        .collect()
}

pub fn git_prefix(dir: &Path) -> Result<String, String> {
    let out = run_git(dir, &["rev-parse", "--show-prefix"])?;
    Ok(String::from_utf8_lossy(&out)
        .trim_end_matches(['\r', '\n'])
        .to_string())
}

pub fn untracked_files(dir: &Path) -> Result<Vec<String>, String> {
    let out = run_git(dir, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    Ok(split_nul(&out))
}

pub fn changed_files_since(dir: &Path, git_ref: &str) -> Result<Vec<String>, String> {
    let prefix = git_prefix(dir)?;
    let out = run_git(
        dir,
        &["diff", "--name-only", "--no-renames", "-z", git_ref, "--", "."],
    )?;
    let mut files: BTreeSet<String> = split_nul(&out)
        .iter()
        .filter_map(|path| strip_git_prefix(path, &prefix))
        .collect();
    files.extend(untracked_files(dir)?);
    Ok(files.into_iter().collect())
}

pub fn staged_files(dir: &Path) -> Result<Vec<String>, String> {
    let prefix = git_prefix(dir)?;
    let out = run_git(
        dir,
        &[
            "diff",
            "--cached",
            "--name-only",
            "--diff-filter=ACMR",
            "-z",
            "--",
            ".",
        ],
    )?;
    let files: BTreeSet<String> = split_nul(&out)
        .iter()
        .filter_map(|path| strip_git_prefix(path, &prefix))
        .collect();
    Ok(files.into_iter().collect())
}

pub fn strip_git_prefix(path: &str, prefix: &str) -> Option<String> {
    path.strip_prefix(prefix)
        .filter(|rel| !rel.is_empty())
        .map(String::from)
}

pub fn read_blobs(dir: &Path, ids: &[String]) -> Result<Vec<Vec<u8>>, String> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut child = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Failed to invoke git: {}", e))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "Failed to open git cat-file input".to_string())?;
    let request = ids.join("\n") + "\n";
    let writer = std::thread::spawn(move || stdin.write_all(request.as_bytes()));
    let out = child
        .wait_with_output()
        .map_err(|e| format!("Failed to read git cat-file output: {}", e))?;
    let written = writer.join().map(|r| r.is_ok()).unwrap_or(false);
    if !written || !out.status.success() {
        return Err("git cat-file failed".to_string());
    }

    let mut rest = out.stdout.as_slice();
    let mut blobs = Vec::with_capacity(ids.len());
    for id in ids {
        let unreadable = || format!("git cat-file could not read object {}", id);
        let eol = rest
            .iter()
            .position(|b| *b == b'\n')
            .ok_or_else(unreadable)?;
        let header = String::from_utf8_lossy(&rest[..eol]).into_owned();
        let size: usize = header
            .rsplit(' ')
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(unreadable)?;
        let start = eol + 1;
        let body = rest.get(start..start + size).ok_or_else(unreadable)?;
        blobs.push(body.to_vec());
        rest = rest.get(start + size + 1..).unwrap_or(&[]);
    }
    Ok(blobs)
}
