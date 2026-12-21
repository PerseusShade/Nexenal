use crate::commands::audit::{filter_by_rel_set, read_text_file};
use crate::manifest::{ForbidRule, IndentRule, JsonParityRule, MaxLinesRule};
use crate::matcher::{FilterMatcher, expand_globs};
use crate::output::{Diagnostic, normalize_rel_path};
use rayon::prelude::*;
use regex::{Regex, RegexBuilder};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

pub(crate) fn check_forbid(
    root: &Path,
    rule: &ForbidRule,
    matcher: &FilterMatcher,
    only_rel_files: Option<&BTreeSet<String>>,
) -> Result<(Vec<PathBuf>, Vec<Diagnostic>), String> {
    let pattern = if rule.regex {
        rule.pattern.clone()
    } else {
        regex::escape(&rule.pattern)
    };
    let compiled: Regex = RegexBuilder::new(&pattern)
        .case_insensitive(rule.case_insensitive)
        .build()
        .map_err(|e| format!("Invalid forbid rule '{}' pattern: {}", rule.id, e))?;

    let files = filter_by_rel_set(
        root,
        expand_globs(root, &rule.include, &rule.exclude, matcher)?,
        only_rel_files,
    );
    let msg = rule
        .message
        .clone()
        .unwrap_or_else(|| format!("Forbidden pattern '{}'", rule.pattern));

    let diags: Vec<Diagnostic> = files
        .par_iter()
        .flat_map(|path| {
            let Some(content) = read_text_file(path) else {
                return Vec::new();
            };
            let rel = normalize_rel_path(path.strip_prefix(root).unwrap_or(path));
            let mut found = Vec::new();
            for (idx, line) in content.lines().enumerate() {
                if compiled.is_match(line) {
                    found.push(Diagnostic {
                        file: Some(rel.clone()),
                        line: Some(idx + 1),
                        column: None,
                        code: Some(rule.id.clone()),
                        message: msg.clone(),
                    });
                }
            }
            found
        })
        .collect();

    Ok((files, diags))
}

pub(crate) fn check_json_parity(
    root: &Path,
    rule: &JsonParityRule,
    matcher: &FilterMatcher,
    only_rel_files: Option<&BTreeSet<String>>,
) -> Result<(Vec<PathBuf>, Vec<Diagnostic>), String> {
    let files = expand_globs(root, &rule.files, &[], matcher)?;
    let mut diags = Vec::new();

    if let Some(allowed) = only_rel_files {
        let any_touched = files.iter().any(|path| {
            let rel = normalize_rel_path(path.strip_prefix(root).unwrap_or(path));
            allowed.contains(&rel)
        });
        if !any_touched {
            return Ok((Vec::new(), diags));
        }
    }

    if files.len() < 2 {
        return Ok((files, diags));
    }

    let mut per_file_keys: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut union_keys: BTreeSet<String> = BTreeSet::new();

    for path in &files {
        let rel = normalize_rel_path(path.strip_prefix(root).unwrap_or(path));
        let raw = match fs::read_to_string(path) {
            Ok(c) => c,
            Err(e) => {
                diags.push(Diagnostic {
                    file: Some(rel),
                    line: None,
                    column: None,
                    code: Some(rule.id.clone()),
                    message: format!("Failed to read JSON file: {}", e),
                });
                continue;
            }
        };
        let parsed: Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(e) => {
                diags.push(Diagnostic {
                    file: Some(rel),
                    line: Some(e.line()),
                    column: Some(e.column()),
                    code: Some(rule.id.clone()),
                    message: format!("Invalid JSON: {}", e),
                });
                continue;
            }
        };

        let mut keys = BTreeSet::new();
        let mut empty_keys = Vec::new();
        flatten_json_keys("", &parsed, &mut keys, &mut empty_keys);

        if rule.no_empty {
            for ek in empty_keys {
                diags.push(Diagnostic {
                    file: Some(rel.clone()),
                    line: None,
                    column: None,
                    code: Some(rule.id.clone()),
                    message: format!("Empty value for key '{}'", ek),
                });
            }
        }

        union_keys.extend(keys.iter().cloned());
        per_file_keys.insert(rel, keys);
    }

    for (rel, keys) in &per_file_keys {
        let missing: Vec<&String> = union_keys.difference(keys).collect();
        if !missing.is_empty() {
            let preview: Vec<&str> = missing.iter().take(8).map(|s| s.as_str()).collect();
            let suffix = if missing.len() > 8 {
                format!(" (+{} more)", missing.len() - 8)
            } else {
                String::new()
            };
            diags.push(Diagnostic {
                file: Some(rel.clone()),
                line: None,
                column: None,
                code: Some(rule.id.clone()),
                message: format!(
                    "Missing {} key(s): [{}]{}",
                    missing.len(),
                    preview.join(", "),
                    suffix
                ),
            });
        }
    }

    Ok((files, diags))
}

fn flatten_json_keys(
    prefix: &str,
    value: &Value,
    out: &mut BTreeSet<String>,
    empty_keys: &mut Vec<String>,
) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                let next = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{}.{}", prefix, k)
                };
                flatten_json_keys(&next, v, out, empty_keys);
            }
        }
        Value::String(s) => {
            if !prefix.is_empty() {
                out.insert(prefix.to_string());
                if s.trim().is_empty() {
                    empty_keys.push(prefix.to_string());
                }
            }
        }
        _ => {
            if !prefix.is_empty() {
                out.insert(prefix.to_string());
            }
        }
    }
}

pub(crate) fn check_indent(
    root: &Path,
    rule: &IndentRule,
    matcher: &FilterMatcher,
    only_rel_files: Option<&BTreeSet<String>>,
) -> Result<(Vec<PathBuf>, Vec<Diagnostic>), String> {
    let style = rule.style.trim().to_ascii_lowercase();
    if style != "spaces" && style != "tabs" {
        return Err(format!(
            "Invalid indent style '{}': expected 'spaces' or 'tabs'",
            rule.style
        ));
    }

    let code = rule
        .id
        .clone()
        .unwrap_or_else(|| format!("indent-{}", style));
    let files = filter_by_rel_set(
        root,
        expand_globs(root, &rule.include, &rule.exclude, matcher)?,
        only_rel_files,
    );

    let diags: Vec<Diagnostic> = files
        .par_iter()
        .flat_map(|path| {
            let Some(content) = read_text_file(path) else {
                return Vec::new();
            };
            let rel = normalize_rel_path(path.strip_prefix(root).unwrap_or(path));
            let mut found = Vec::new();

            for (idx, line) in content.lines().enumerate() {
                if line.trim().is_empty() {
                    continue;
                }
                let leading: String = line
                    .chars()
                    .take_while(|c| *c == ' ' || *c == '\t')
                    .collect();
                if leading.is_empty() {
                    continue;
                }

                if style == "spaces" {
                    if leading.contains('\t') {
                        found.push(Diagnostic {
                            file: Some(rel.clone()),
                            line: Some(idx + 1),
                            column: Some(1),
                            code: Some(code.clone()),
                            message: "Tab indentation found (expected spaces)".to_string(),
                        });
                    } else if let Some(size) = rule.size
                        && size > 0
                        && !leading.len().is_multiple_of(size)
                    {
                        let rest = line.trim_start();
                        if !rest.starts_with('*') && !rest.starts_with('|') {
                            found.push(Diagnostic {
                                file: Some(rel.clone()),
                                line: Some(idx + 1),
                                column: Some(1),
                                code: Some(code.clone()),
                                message: format!(
                                    "Indentation width {} is not a multiple of {}",
                                    leading.len(),
                                    size
                                ),
                            });
                        }
                    }
                } else if leading.starts_with(' ') {
                    let rest = line.trim_start();
                    if !rest.starts_with('*') {
                        found.push(Diagnostic {
                            file: Some(rel.clone()),
                            line: Some(idx + 1),
                            column: Some(1),
                            code: Some(code.clone()),
                            message: "Space indentation found (expected tabs)".to_string(),
                        });
                    }
                }
            }

            found
        })
        .collect();

    Ok((files, diags))
}

pub(crate) fn check_max_lines(
    root: &Path,
    rule: &MaxLinesRule,
    matcher: &FilterMatcher,
    only_rel_files: Option<&BTreeSet<String>>,
) -> Result<(Vec<PathBuf>, Vec<Diagnostic>), String> {
    let code = rule
        .id
        .clone()
        .unwrap_or_else(|| "max-file-lines".to_string());
    let files = filter_by_rel_set(
        root,
        expand_globs(root, &rule.include, &rule.exclude, matcher)?,
        only_rel_files,
    );

    let diags: Vec<Diagnostic> = files
        .par_iter()
        .filter_map(|path| {
            let content = read_text_file(path)?;
            let count = content.lines().count();
            if count > rule.max {
                let rel = normalize_rel_path(path.strip_prefix(root).unwrap_or(path));
                Some(Diagnostic {
                    file: Some(rel),
                    line: Some(count),
                    column: None,
                    code: Some(code.clone()),
                    message: format!("File has {} lines (max allowed: {})", count, rule.max),
                })
            } else {
                None
            }
        })
        .collect();

    Ok((files, diags))
}
