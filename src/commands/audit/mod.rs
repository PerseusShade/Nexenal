pub mod comments;
pub mod rules;

pub use comments::scan_comments_in_source;

use crate::manifest::AuditConfig;
use crate::matcher::FilterMatcher;
use crate::output::{Diagnostic, OutputMode, format_duration, normalize_rel_path};
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

const MAX_AUDIT_FILE_BYTES: u64 = 5 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct AuditReport {
    pub ok: bool,
    pub duration_ms: u128,
    pub rules_checked: usize,
    pub files_scanned: usize,
    pub violations: Vec<Diagnostic>,
}

pub fn run_audit(
    root: &Path,
    cfg: &AuditConfig,
    matcher: &FilterMatcher,
) -> Result<AuditReport, String> {
    run_audit_filtered(root, cfg, matcher, None)
}

pub fn run_audit_filtered(
    root: &Path,
    cfg: &AuditConfig,
    matcher: &FilterMatcher,
    only_rel_files: Option<&BTreeSet<String>>,
) -> Result<AuditReport, String> {
    let start = Instant::now();
    let mut violations = Vec::new();
    let mut scanned_files: BTreeSet<PathBuf> = BTreeSet::new();
    let mut rules_checked = 0usize;

    if let Some(ref nc) = cfg.no_comments
        && nc.enabled
    {
        rules_checked += 1;
        let (files, mut diags) = comments::check_no_comments(root, nc, matcher, only_rel_files)?;
        scanned_files.extend(files);
        violations.append(&mut diags);
    }

    for rule in &cfg.forbid {
        rules_checked += 1;
        let (files, mut diags) = rules::check_forbid(root, rule, matcher, only_rel_files)?;
        scanned_files.extend(files);
        violations.append(&mut diags);
    }

    for rule in &cfg.json_parity {
        rules_checked += 1;
        let (files, mut diags) = rules::check_json_parity(root, rule, matcher, only_rel_files)?;
        scanned_files.extend(files);
        violations.append(&mut diags);
    }

    for rule in &cfg.indent {
        rules_checked += 1;
        let (files, mut diags) = rules::check_indent(root, rule, matcher, only_rel_files)?;
        scanned_files.extend(files);
        violations.append(&mut diags);
    }

    if only_rel_files.is_none() && !cfg.require_files.is_empty() {
        rules_checked += cfg.require_files.len();
        for req in &cfg.require_files {
            let target = root.join(req);
            if !target.exists() {
                violations.push(Diagnostic {
                    file: Some(req.replace('\\', "/")),
                    line: None,
                    column: None,
                    code: Some("require-file".to_string()),
                    message: "Required file is missing".to_string(),
                });
            }
        }
    }

    for rule in &cfg.max_file_lines {
        rules_checked += 1;
        let (files, mut diags) = rules::check_max_lines(root, rule, matcher, only_rel_files)?;
        scanned_files.extend(files);
        violations.append(&mut diags);
    }

    violations.sort_by(|a, b| {
        a.file
            .cmp(&b.file)
            .then(a.line.cmp(&b.line))
            .then(a.code.cmp(&b.code))
            .then(a.message.cmp(&b.message))
    });

    Ok(AuditReport {
        ok: violations.is_empty(),
        duration_ms: start.elapsed().as_millis(),
        rules_checked,
        files_scanned: scanned_files.len(),
        violations,
    })
}

pub fn print_audit_report(report: &AuditReport, mode: OutputMode, max_errors: usize) {
    match mode {
        OutputMode::Json => {
            if let Ok(json) = serde_json::to_string_pretty(report) {
                println!("{}", json);
            }
        }
        OutputMode::Ai => {
            if report.ok {
                println!(
                    "OK [audit: {} rule(s), {} file(s)] ({})",
                    report.rules_checked,
                    report.files_scanned,
                    format_duration(report.duration_ms)
                );
            } else {
                println!(
                    "FAIL [audit: {} violation(s)] ({})",
                    report.violations.len(),
                    format_duration(report.duration_ms)
                );
                let shown = report.violations.len().min(max_errors);
                for v in report.violations.iter().take(shown) {
                    println!("  {}", v.format_compact());
                }
                if report.violations.len() > shown {
                    println!(
                        "  ... (+{} more violations omitted; re-run with --max-errors {})",
                        report.violations.len() - shown,
                        report.violations.len()
                    );
                }
            }
        }
        OutputMode::Human => {
            if report.ok {
                println!(
                    "[PASS] Audit passed ({} rule(s), {} file(s) scanned in {})",
                    report.rules_checked,
                    report.files_scanned,
                    format_duration(report.duration_ms)
                );
            } else {
                println!(
                    "[FAIL] Audit found {} violation(s) across {} rule(s) ({}):",
                    report.violations.len(),
                    report.rules_checked,
                    format_duration(report.duration_ms)
                );
                let shown = report.violations.len().min(max_errors);
                for v in report.violations.iter().take(shown) {
                    println!("  {}", v.format_compact());
                }
                if report.violations.len() > shown {
                    println!(
                        "  ... (+{} more violations omitted; use --max-errors {} to view all)",
                        report.violations.len() - shown,
                        report.violations.len()
                    );
                }
            }
        }
    }
}

pub(crate) fn filter_by_rel_set(
    root: &Path,
    files: Vec<PathBuf>,
    only_rel_files: Option<&BTreeSet<String>>,
) -> Vec<PathBuf> {
    let Some(allowed) = only_rel_files else {
        return files;
    };
    files
        .into_iter()
        .filter(|path| {
            let rel = normalize_rel_path(path.strip_prefix(root).unwrap_or(path));
            allowed.contains(&rel)
        })
        .collect()
}

pub(crate) fn read_text_file(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    if meta.len() > MAX_AUDIT_FILE_BYTES {
        return None;
    }
    fs::read_to_string(path).ok()
}
