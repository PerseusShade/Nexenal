use crate::matcher::{FilterMatcher, WalkEntry, collect_entries};
use crate::output::{OutputMode, normalize_rel_path};
use crate::updater::copy_to_clipboard;
use rayon::prelude::*;
use regex::Regex;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Debug, Clone, Serialize)]
pub struct MapSummary {
    pub project: String,
    pub stacks: Vec<String>,
    pub files: usize,
    pub total_lines: usize,
    pub estimated_tokens: usize,
    pub tree: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub symbols: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone)]
pub struct MapOptions {
    pub dir: String,
    pub max_depth: usize,
    pub max_entries: usize,
    pub symbols: bool,
    pub no_stats: bool,
    pub output: Option<String>,
    pub clipboard: bool,
    pub ignore: Vec<String>,
    pub mode: OutputMode,
}

pub fn execute(opts: MapOptions, base_ignores: &[String]) -> io::Result<()> {
    let root = Path::new(&opts.dir);
    let matcher = FilterMatcher::new(base_ignores, &opts.ignore);
    let summary = build_map_with_options(
        root,
        &matcher,
        opts.max_depth,
        opts.max_entries,
        opts.symbols,
        !opts.no_stats,
    )?;

    let rendered = match opts.mode {
        OutputMode::Json => serde_json::to_string_pretty(&summary).unwrap_or_default(),
        OutputMode::Ai | OutputMode::Human => render_text_map(&summary, opts.mode == OutputMode::Ai),
    };

    if opts.clipboard {
        if let Err(e) = copy_to_clipboard(&rendered) {
            eprintln!("[ERROR] Failed to copy map to clipboard: {}", e);
        } else if opts.mode == OutputMode::Human {
            println!(
                "[SUCCESS] Compact project map copied to clipboard (~{} tokens).",
                summary.estimated_tokens
            );
        }
    } else if let Some(ref out_file) = opts.output {
        fs::write(out_file, &rendered)?;
        if opts.mode == OutputMode::Human {
            println!(
                "[SUCCESS] Project map written to '{}' (~{} tokens).",
                out_file, summary.estimated_tokens
            );
        }
    } else {
        print!("{}", rendered);
        if !rendered.ends_with('\n') {
            println!();
        }
    }

    Ok(())
}

pub fn build_map(
    root: &Path,
    matcher: &FilterMatcher,
    max_depth: usize,
    max_entries: usize,
    include_symbols: bool,
) -> io::Result<MapSummary> {
    build_map_with_options(root, matcher, max_depth, max_entries, include_symbols, true)
}

pub fn build_map_with_options(
    root: &Path,
    matcher: &FilterMatcher,
    max_depth: usize,
    max_entries: usize,
    include_symbols: bool,
    compute_stats: bool,
) -> io::Result<MapSummary> {
    let abs = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let project = abs
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".to_string());

    let entries = collect_entries(root, matcher, true, None);
    let file_entries: Vec<&WalkEntry> = entries.iter().filter(|e| !e.is_dir).collect();
    let files_paths: Vec<PathBuf> = file_entries.iter().map(|e| e.path.clone()).collect();
    let stacks = detect_stacks(root, &files_paths);

    struct FileScan {
        lines: usize,
        symbols: Option<(String, Vec<String>)>,
    }

    let (total_lines, symbols) = if compute_stats || include_symbols {
        let per_file: Vec<FileScan> = file_entries
            .par_iter()
            .map(|entry| {
                if let Ok(meta) = fs::metadata(&entry.path)
                    && meta.len() > 2 * 1024 * 1024
                {
                    return FileScan {
                        lines: 0,
                        symbols: None,
                    };
                }

                if include_symbols {
                    let Ok(content) = fs::read_to_string(&entry.path) else {
                        return FileScan {
                            lines: 0,
                            symbols: None,
                        };
                    };
                    let lines = if compute_stats {
                        content.lines().count()
                    } else {
                        0
                    };
                    let ext = entry
                        .path
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let extracted = extract_symbols(&ext, &content);
                    let sym_pair = if extracted.is_empty() {
                        None
                    } else {
                        Some((entry.rel_path.clone(), extracted))
                    };
                    FileScan {
                        lines,
                        symbols: sym_pair,
                    }
                } else {
                    let Ok(bytes) = fs::read(&entry.path) else {
                        return FileScan {
                            lines: 0,
                            symbols: None,
                        };
                    };
                    FileScan {
                        lines: count_text_lines(&bytes),
                        symbols: None,
                    }
                }
            })
            .collect();

        let mut total = 0usize;
        let mut sym_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for scan in per_file {
            total += scan.lines;
            if let Some((rel, syms)) = scan.symbols {
                sym_map.insert(rel, syms);
            }
        }
        (total, sym_map)
    } else {
        (0, BTreeMap::new())
    };

    let children = index_tree_children(&entries);
    let mut tree = format!("{}/\n", project);
    render_compact_tree("", "", 0, max_depth, max_entries, &children, &mut tree);

    let approx_chars = tree.len()
        + symbols
            .iter()
            .map(|(k, v)| k.len() + v.iter().map(|s| s.len() + 2).sum::<usize>())
            .sum::<usize>();
    let estimated_tokens = (approx_chars / 4).max(1);

    Ok(MapSummary {
        project,
        stacks,
        files: file_entries.len(),
        total_lines,
        estimated_tokens,
        tree,
        symbols,
    })
}

fn count_text_lines(bytes: &[u8]) -> usize {
    if bytes.is_empty() {
        return 0;
    }
    let sample_len = bytes.len().min(8192);
    if bytes[..sample_len].contains(&0) {
        return 0;
    }
    let newlines = bytes.iter().filter(|&&b| b == b'\n').count();
    if bytes.last() == Some(&b'\n') {
        newlines
    } else {
        newlines + 1
    }
}

fn index_tree_children(entries: &[WalkEntry]) -> BTreeMap<String, (Vec<String>, Vec<String>)> {
    let mut map: BTreeMap<String, (Vec<String>, Vec<String>)> = BTreeMap::new();
    for entry in entries {
        let (parent, name) = match entry.rel_path.rsplit_once('/') {
            Some((p, n)) => (p.to_string(), n.to_string()),
            None => (String::new(), entry.rel_path.clone()),
        };
        let slot = map.entry(parent).or_default();
        if entry.is_dir {
            slot.0.push(name);
        } else {
            slot.1.push(name);
        }
    }
    for (dirs, files) in map.values_mut() {
        dirs.sort();
        dirs.dedup();
        files.sort();
        files.dedup();
    }
    map
}

fn render_text_map(summary: &MapSummary, compact_ai: bool) -> String {
    let mut out = String::new();
    let stack_str = if summary.stacks.is_empty() {
        "generic".to_string()
    } else {
        summary.stacks.join(", ")
    };

    if compact_ai {
        out.push_str(&format!(
            "PROJECT {} | stacks: [{}] | files: {} | lines: {}\n",
            summary.project, stack_str, summary.files, summary.total_lines
        ));
    } else {
        out.push_str(&format!(
            "PROJECT {} | stacks: [{}] | files: {} | lines: {} | ~{} tokens\n",
            summary.project,
            stack_str,
            summary.files,
            summary.total_lines,
            summary.estimated_tokens
        ));
    }
    out.push_str(&summary.tree);

    if !summary.symbols.is_empty() {
        out.push_str("\nSYMBOLS:\n");
        for (file, syms) in &summary.symbols {
            out.push_str(&format!("  {}: {}\n", file, syms.join(", ")));
        }
    }

    out
}

fn render_compact_tree(
    parent_rel: &str,
    prefix: &str,
    depth: usize,
    max_depth: usize,
    max_entries: usize,
    children: &BTreeMap<String, (Vec<String>, Vec<String>)>,
    out: &mut String,
) {
    if depth >= max_depth {
        return;
    }

    let Some((dirs, files)) = children.get(parent_rel) else {
        return;
    };

    let visible_dirs = dirs.len().min(max_entries);
    let hidden_dirs = dirs.len().saturating_sub(visible_dirs);
    let visible_files = files.len().min(max_entries);
    let hidden_files = files.len().saturating_sub(visible_files);

    let total_rows = visible_dirs
        + usize::from(hidden_dirs > 0)
        + visible_files
        + usize::from(hidden_files > 0);

    let mut row_idx = 0usize;

    for name in dirs.iter().take(visible_dirs) {
        row_idx += 1;
        let is_last = row_idx == total_rows;
        let connector = if is_last { "└── " } else { "├── " };
        out.push_str(&format!("{}{}{}/\n", prefix, connector, name));
        let next_prefix = if is_last {
            format!("{}    ", prefix)
        } else {
            format!("{}│   ", prefix)
        };
        let next_rel = if parent_rel.is_empty() {
            name.clone()
        } else {
            format!("{}/{}", parent_rel, name)
        };
        render_compact_tree(
            &next_rel,
            &next_prefix,
            depth + 1,
            max_depth,
            max_entries,
            children,
            out,
        );
    }

    if hidden_dirs > 0 {
        row_idx += 1;
        let is_last = row_idx == total_rows;
        let connector = if is_last { "└── " } else { "├── " };
        out.push_str(&format!(
            "{}{}... (+{} dirs)\n",
            prefix, connector, hidden_dirs
        ));
    }

    for name in files.iter().take(visible_files) {
        row_idx += 1;
        let is_last = row_idx == total_rows;
        let connector = if is_last { "└── " } else { "├── " };
        out.push_str(&format!("{}{}{}\n", prefix, connector, name));
    }

    if hidden_files > 0 {
        let mut ext_counts: BTreeMap<String, usize> = BTreeMap::new();
        for name in files.iter().skip(visible_files) {
            let ext = Path::new(name)
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| format!(".{}", s))
                .unwrap_or_else(|| "other".to_string());
            *ext_counts.entry(ext).or_insert(0) += 1;
        }
        let breakdown: Vec<String> = ext_counts
            .iter()
            .map(|(ext, count)| format!("{} {}", count, ext))
            .collect();
        out.push_str(&format!(
            "{}└── ... (+{} files: {})\n",
            prefix,
            hidden_files,
            breakdown.join(", ")
        ));
    }
}

pub fn detect_stacks(root: &Path, files: &[std::path::PathBuf]) -> Vec<String> {
    let mut stacks = BTreeSet::new();
    for path in files {
        let rel = normalize_rel_path(path.strip_prefix(root).unwrap_or(path));
        let depth = rel.matches('/').count();
        if depth > 2 {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        match name {
            "Cargo.toml" => {
                stacks.insert("rust".to_string());
            }
            "go.mod" => {
                stacks.insert("go".to_string());
            }
            "package.json" => {
                if let Ok(raw) = fs::read_to_string(path) {
                    if raw.contains("\"react\"") {
                        stacks.insert("react".to_string());
                    }
                    if raw.contains("\"typescript\"") {
                        stacks.insert("typescript".to_string());
                    } else {
                        stacks.insert("node".to_string());
                    }
                    if raw.contains("\"vite\"") {
                        stacks.insert("vite".to_string());
                    }
                } else {
                    stacks.insert("node".to_string());
                }
            }
            "pyproject.toml" | "requirements.txt" => {
                stacks.insert("python".to_string());
            }
            "Dockerfile" => {
                stacks.insert("docker".to_string());
            }
            _ => {}
        }
    }
    stacks.into_iter().collect()
}

fn extract_symbols(ext: &str, content: &str) -> Vec<String> {
    static RS_RE: OnceLock<Regex> = OnceLock::new();
    static GO_RE: OnceLock<Regex> = OnceLock::new();
    static TS_RE: OnceLock<Regex> = OnceLock::new();
    static PY_RE: OnceLock<Regex> = OnceLock::new();

    let re = match ext {
        "rs" => RS_RE.get_or_init(|| {
            Regex::new(r"^\s*pub(?:\(crate\))?\s+(?:async\s+)?(?:fn|struct|enum|trait)\s+([A-Za-z_][A-Za-z0-9_]*)").unwrap()
        }),
        "go" => GO_RE.get_or_init(|| {
            Regex::new(r"^func\s+(?:\([^)]+\)\s+)?([A-Z][A-Za-z0-9_]*)\s*\(").unwrap()
        }),
        "ts" | "tsx" | "js" | "jsx" | "mjs" => TS_RE.get_or_init(|| {
            Regex::new(r"^\s*export\s+(?:default\s+)?(?:async\s+)?(?:function|class|const|interface|type)\s+([A-Za-z_][A-Za-z0-9_]*)").unwrap()
        }),
        "py" => PY_RE.get_or_init(|| {
            Regex::new(r"^(?:async\s+)?(?:def|class)\s+([A-Za-z][A-Za-z0-9_]*)").unwrap()
        }),
        _ => return Vec::new(),
    };

    let mut out = Vec::new();
    for line in content.lines() {
        if let Some(caps) = re.captures(line) {
            let sym = caps[1].to_string();
            if !out.contains(&sym) {
                out.push(sym);
            }
            if out.len() >= 12 {
                break;
            }
        }
    }
    out
}
