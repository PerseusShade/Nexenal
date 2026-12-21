use crate::git::{git_prefix, strip_git_prefix};
use crate::matcher::FilterMatcher;
use crate::output::OutputMode;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, Serialize)]
pub struct DiffFileStat {
    pub status: String,
    pub path: String,
    pub insertions: usize,
    pub deletions: usize,
    pub binary: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiffReport {
    pub clean: bool,
    pub files_changed: usize,
    pub files_ignored: usize,
    pub insertions: usize,
    pub deletions: usize,
    pub files: Vec<DiffFileStat>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub patch: Option<String>,
    pub truncated_lines: usize,
}

pub struct DiffOptions {
    pub dir: String,
    pub staged: bool,
    pub base: Option<String>,
    pub stat_only: bool,
    pub max_lines: Option<usize>,
    pub ignore: Vec<String>,
    pub mode: OutputMode,
}

pub fn execute(opts: DiffOptions, base_ignores: &[String]) -> Result<DiffReport, String> {
    let root = Path::new(&opts.dir);
    let matcher = FilterMatcher::new(base_ignores, &opts.ignore);
    let max_lines = opts.max_lines.unwrap_or(match opts.mode {
        OutputMode::Ai => 120,
        OutputMode::Human | OutputMode::Json => 400,
    });

    let report = build_diff_report(
        root,
        opts.staged,
        opts.base.as_deref(),
        opts.stat_only,
        max_lines,
        opts.mode == OutputMode::Ai,
        &matcher,
    )?;

    print_diff_report(&report, opts.mode, max_lines);
    Ok(report)
}

pub fn build_diff_report(
    root: &Path,
    staged: bool,
    base: Option<&str>,
    stat_only: bool,
    max_lines: usize,
    compact_patch: bool,
    matcher: &FilterMatcher,
) -> Result<DiffReport, String> {
    let prefix = git_prefix(root)?;
    let mut base_args: Vec<String> = vec!["diff".to_string(), "--no-color".to_string()];
    if staged {
        base_args.push("--cached".to_string());
    } else if let Some(ref_name) = base {
        base_args.push(ref_name.to_string());
    }

    let status_map = collect_name_status(root, &base_args, &prefix)?;
    let numstat_map = collect_numstat(root, &base_args, &prefix)?;

    let mut all_paths: BTreeSet<String> = BTreeSet::new();
    all_paths.extend(status_map.keys().cloned());
    all_paths.extend(numstat_map.keys().cloned());

    let mut untracked_set = BTreeSet::new();
    if !staged {
        for u in collect_untracked(root)? {
            all_paths.insert(u.clone());
            untracked_set.insert(u);
        }
    }

    let mut files = Vec::new();
    let mut tracked_kept = Vec::new();
    let mut files_ignored = 0usize;
    let mut total_ins = 0usize;
    let mut total_del = 0usize;

    for rel in all_paths {
        if matcher.should_ignore(Path::new(&rel)) {
            files_ignored += 1;
            continue;
        }

        let is_untracked = untracked_set.contains(&rel) && !status_map.contains_key(&rel);
        let status = if is_untracked {
            "?".to_string()
        } else {
            status_map
                .get(&rel)
                .cloned()
                .unwrap_or_else(|| "M".to_string())
        };

        let (ins, del, binary) = if is_untracked {
            let line_count = std::fs::read_to_string(root.join(&rel))
                .map(|c| c.lines().count())
                .unwrap_or(0);
            (line_count, 0, false)
        } else {
            numstat_map.get(&rel).copied().unwrap_or((0, 0, false))
        };

        total_ins += ins;
        total_del += del;

        if !is_untracked {
            tracked_kept.push(rel.clone());
        }

        files.push(DiffFileStat {
            status,
            path: rel,
            insertions: ins,
            deletions: del,
            binary,
        });
    }

    let (patch, truncated_lines) = if stat_only || tracked_kept.is_empty() {
        (None, 0)
    } else {
        let raw_patch = collect_patch(root, &base_args, &tracked_kept)?;
        let formatted = if compact_patch {
            compact_unified_diff(&raw_patch)
        } else {
            raw_patch
        };
        let (capped, omitted) = cap_lines(&formatted, max_lines);
        (if capped.is_empty() { None } else { Some(capped) }, omitted)
    };

    Ok(DiffReport {
        clean: files.is_empty(),
        files_changed: files.len(),
        files_ignored,
        insertions: total_ins,
        deletions: total_del,
        files,
        patch,
        truncated_lines,
    })
}

fn collect_name_status(
    root: &Path,
    base_args: &[String],
    prefix: &str,
) -> Result<BTreeMap<String, String>, String> {
    let mut args = base_args.to_vec();
    args.push("--name-status".to_string());
    args.push("--".to_string());
    args.push(".".to_string());

    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(&args)
        .output()
        .map_err(|e| format!("Failed to run git diff --name-status: {}", e))?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("git diff failed: {}", stderr));
    }

    let mut map = BTreeMap::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() >= 2 {
            let code = parts[0].chars().next().unwrap_or('M').to_string();
            let raw_path = if parts.len() >= 3 && (code == "R" || code == "C") {
                parts[2]
            } else {
                parts[1]
            };
            if let Some(rel) = strip_git_prefix(raw_path, prefix) {
                map.insert(rel, code);
            }
        }
    }
    Ok(map)
}

fn collect_numstat(
    root: &Path,
    base_args: &[String],
    prefix: &str,
) -> Result<BTreeMap<String, (usize, usize, bool)>, String> {
    let mut args = base_args.to_vec();
    args.push("--numstat".to_string());
    args.push("--".to_string());
    args.push(".".to_string());

    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(&args)
        .output()
        .map_err(|e| format!("Failed to run git diff --numstat: {}", e))?;

    if !out.status.success() {
        return Ok(BTreeMap::new());
    }

    let mut map = BTreeMap::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() >= 3 {
            let binary = parts[0] == "-" || parts[1] == "-";
            let ins = parts[0].parse::<usize>().unwrap_or(0);
            let del = parts[1].parse::<usize>().unwrap_or(0);
            let raw_path = parts.last().copied().unwrap_or("");
            if let Some(rel) = strip_git_prefix(raw_path, prefix) {
                map.insert(rel, (ins, del, binary));
            }
        }
    }
    Ok(map)
}

fn collect_untracked(root: &Path) -> Result<Vec<String>, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "--others", "--exclude-standard"])
        .output()
        .map_err(|e| format!("Failed to run git ls-files: {}", e))?;

    if !out.status.success() {
        return Ok(Vec::new());
    }

    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.trim().replace('\\', "/"))
        .filter(|l| !l.is_empty())
        .collect())
}

fn collect_patch(root: &Path, base_args: &[String], paths: &[String]) -> Result<String, String> {
    let mut full = String::new();
    for chunk in paths.chunks(60) {
        let mut args = base_args.to_vec();
        args.push("-U2".to_string());
        args.push("--".to_string());
        args.extend(chunk.iter().cloned());

        let out = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(&args)
            .output()
            .map_err(|e| format!("Failed to run git diff: {}", e))?;

        if out.status.success() {
            full.push_str(&String::from_utf8_lossy(&out.stdout));
        }
    }
    Ok(full)
}

pub fn compact_unified_diff(raw: &str) -> String {
    let mut out = String::new();
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            let file = rest
                .split(" b/")
                .nth(1)
                .unwrap_or(rest)
                .trim_matches('"');
            out.push_str(&format!("--- {}\n", file));
            continue;
        }
        if line.starts_with("index ")
            || line.starts_with("--- ")
            || line.starts_with("+++ ")
            || line.starts_with("new file mode")
            || line.starts_with("deleted file mode")
            || line.starts_with("old mode")
            || line.starts_with("new mode")
            || line.starts_with("similarity index")
            || line.starts_with("rename from")
            || line.starts_with("rename to")
        {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn cap_lines(text: &str, max_lines: usize) -> (String, usize) {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= max_lines {
        return (text.to_string(), 0);
    }
    let kept = lines[..max_lines].join("\n");
    (kept, lines.len() - max_lines)
}

pub fn print_diff_report(report: &DiffReport, mode: OutputMode, max_lines: usize) {
    match mode {
        OutputMode::Json => {
            if let Ok(json) = serde_json::to_string_pretty(report) {
                println!("{}", json);
            }
        }
        OutputMode::Ai => {
            if report.clean {
                if report.files_ignored > 0 {
                    println!(
                        "OK [diff: clean, {} ignored]",
                        report.files_ignored
                    );
                } else {
                    println!("OK [diff: clean]");
                }
                return;
            }
            let ignored_part = if report.files_ignored > 0 {
                format!(", {} ignored", report.files_ignored)
            } else {
                String::new()
            };
            println!(
                "DIFF [{} file(s), +{} -{}{}]",
                report.files_changed, report.insertions, report.deletions, ignored_part
            );
            for f in &report.files {
                if f.binary {
                    println!("  {} {} (binary)", f.status, f.path);
                } else {
                    println!("  {} {} (+{} -{})", f.status, f.path, f.insertions, f.deletions);
                }
            }
            if let Some(ref patch) = report.patch {
                print!("{}", patch);
                if !patch.ends_with('\n') {
                    println!();
                }
                if report.truncated_lines > 0 {
                    println!(
                        "... (+{} lines omitted; re-run with --max-lines {})",
                        report.truncated_lines,
                        max_lines + report.truncated_lines
                    );
                }
            }
        }
        OutputMode::Human => {
            if report.clean {
                println!(
                    "Working tree diff is clean ({} ignored file(s) filtered).",
                    report.files_ignored
                );
                return;
            }
            println!(
                "Nexenal [Diff] {} file(s) (+{} -{}, {} ignored file(s) filtered):",
                report.files_changed, report.insertions, report.deletions, report.files_ignored
            );
            for f in &report.files {
                if f.binary {
                    println!("  {} {:<40} (binary)", f.status, f.path);
                } else {
                    println!(
                        "  {} {:<40} (+{} -{})",
                        f.status, f.path, f.insertions, f.deletions
                    );
                }
            }
            if let Some(ref patch) = report.patch {
                println!();
                print!("{}", patch);
                if !patch.ends_with('\n') {
                    println!();
                }
                if report.truncated_lines > 0 {
                    println!(
                        "... (+{} lines omitted; use --max-lines {} to view all)",
                        report.truncated_lines,
                        max_lines + report.truncated_lines
                    );
                }
            }
        }
    }
}
