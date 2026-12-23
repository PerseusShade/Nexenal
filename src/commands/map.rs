use crate::budget::estimate_tokens;
use crate::matcher::{FilterMatcher, WalkEntry, collect_entries};
use crate::output::{OutputMode, emit, normalize_rel_path};
use crate::symbols::{Lang, extract, format_range};
use crate::updater::copy_to_clipboard;
use rayon::prelude::*;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub const DEFAULT_MAX_SYMBOLS: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MapSymbol {
    pub name: String,
    pub kind: &'static str,
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct MapSummary {
    pub project: String,
    pub stacks: Vec<String>,
    pub files: usize,
    pub total_lines: usize,
    pub estimated_tokens: usize,
    pub tree: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub symbols: BTreeMap<String, Vec<MapSymbol>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub hidden_symbols: BTreeMap<String, usize>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub syntax_errors: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub budget_note: Option<String>,
}

#[derive(Debug, Clone, Copy)]
struct View {
    max_depth: usize,
    max_entries: usize,
    max_symbols: usize,
}

struct ProjectScan {
    project: String,
    stacks: Vec<String>,
    entries: Vec<WalkEntry>,
    files: usize,
    total_lines: usize,
    symbols: BTreeMap<String, Vec<MapSymbol>>,
    members: BTreeMap<String, Vec<bool>>,
    syntax_errors: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct MapOptions {
    pub dir: String,
    pub max_depth: usize,
    pub max_entries: usize,
    pub symbols: bool,
    pub max_symbols: usize,
    pub budget: Option<usize>,
    pub no_stats: bool,
    pub output: Option<String>,
    pub clipboard: bool,
    pub ignore: Vec<String>,
    pub mode: OutputMode,
}

pub fn execute(opts: MapOptions, base_ignores: &[String]) -> io::Result<()> {
    let root = Path::new(&opts.dir);
    let matcher = FilterMatcher::new(base_ignores, &opts.ignore);
    let scan = scan_project(root, &matcher, opts.symbols, !opts.no_stats);
    let view = View {
        max_depth: opts.max_depth,
        max_entries: opts.max_entries,
        max_symbols: if opts.max_symbols == 0 {
            usize::MAX
        } else {
            opts.max_symbols
        },
    };
    let render = |summary: &MapSummary| match opts.mode {
        OutputMode::Json => serde_json::to_string_pretty(summary).unwrap_or_default(),
        OutputMode::Ai | OutputMode::Human => {
            render_text_map(summary, opts.mode == OutputMode::Ai)
        }
    };
    let summary = match opts.budget {
        Some(tokens) => fit_budget(&scan, view, tokens, &render),
        None => summarize(&scan, view),
    };
    let rendered = render(&summary);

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
        emit(&rendered);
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
    let scan = scan_project(root, matcher, include_symbols, compute_stats);
    Ok(summarize(
        &scan,
        View {
            max_depth,
            max_entries,
            max_symbols: DEFAULT_MAX_SYMBOLS,
        },
    ))
}

#[derive(Default)]
struct FileScan {
    lines: usize,
    symbols: Vec<MapSymbol>,
    members: Vec<bool>,
    syntax_errors: bool,
}

fn scan_file(path: &Path, include_symbols: bool, compute_stats: bool) -> FileScan {
    let mut scan = FileScan::default();
    let too_large = fs::metadata(path)
        .map(|meta| meta.len() > 2 * 1024 * 1024)
        .unwrap_or(false);
    if too_large {
        return scan;
    }
    let Ok(bytes) = fs::read(path) else {
        return scan;
    };
    if compute_stats {
        scan.lines = count_text_lines(&bytes);
    }
    let lang = Lang::from_path(path).filter(|l| *l != Lang::Markdown);
    if let Some(lang) = lang
        && include_symbols
        && let Ok(source) = std::str::from_utf8(&bytes)
    {
        let found = extract(lang, source);
        scan.syntax_errors = found.syntax_errors;
        for symbol in found.symbols {
            if symbol.public && !matches!(symbol.kind, "impl" | "field" | "var") {
                scan.members.push(symbol.parent.is_some());
                scan.symbols.push(MapSymbol {
                    name: symbol.name,
                    kind: symbol.kind,
                    start: symbol.start,
                    end: symbol.end,
                });
            }
        }
    }
    scan
}

fn scan_project(
    root: &Path,
    matcher: &FilterMatcher,
    include_symbols: bool,
    compute_stats: bool,
) -> ProjectScan {
    let abs = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let project = abs
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".to_string());

    let entries = collect_entries(root, matcher, true, None);
    let file_entries: Vec<&WalkEntry> = entries.iter().filter(|e| !e.is_dir).collect();
    let paths: Vec<PathBuf> = file_entries.iter().map(|e| e.path.clone()).collect();
    let mut scan = ProjectScan {
        project,
        stacks: detect_stacks(root, &paths),
        files: paths.len(),
        total_lines: 0,
        symbols: BTreeMap::new(),
        members: BTreeMap::new(),
        syntax_errors: Vec::new(),
        entries: Vec::new(),
    };
    if compute_stats || include_symbols {
        let per_file: Vec<FileScan> = paths
            .par_iter()
            .map(|path| scan_file(path, include_symbols, compute_stats))
            .collect();
        for (entry, file) in file_entries.iter().zip(per_file) {
            scan.total_lines += file.lines;
            if file.syntax_errors {
                scan.syntax_errors.push(entry.rel_path.clone());
            }
            if !file.symbols.is_empty() {
                scan.symbols.insert(entry.rel_path.clone(), file.symbols);
                scan.members.insert(entry.rel_path.clone(), file.members);
            }
        }
    }
    scan.entries = entries;
    scan
}

fn summarize(scan: &ProjectScan, view: View) -> MapSummary {
    let children = index_tree_children(&scan.entries);
    let mut tree = format!("{}/\n", scan.project);
    render_compact_tree(
        "",
        "",
        0,
        view.max_depth,
        view.max_entries,
        &children,
        &mut tree,
    );

    let mut symbols = BTreeMap::new();
    let mut hidden_symbols = BTreeMap::new();
    for (file, all) in &scan.symbols {
        let members = &scan.members[file];
        let mut order: Vec<usize> = (0..all.len()).collect();
        order.sort_by_key(|i| (members[*i], *i));
        order.truncate(view.max_symbols);
        order.sort_unstable();
        if order.len() < all.len() {
            hidden_symbols.insert(file.clone(), all.len() - order.len());
        }
        symbols.insert(
            file.clone(),
            order.into_iter().map(|i| all[i].clone()).collect(),
        );
    }

    let mut summary = MapSummary {
        project: scan.project.clone(),
        stacks: scan.stacks.clone(),
        files: scan.files,
        total_lines: scan.total_lines,
        estimated_tokens: 0,
        tree,
        symbols,
        hidden_symbols,
        syntax_errors: scan.syntax_errors.clone(),
        budget_note: None,
    };
    summary.estimated_tokens = estimate_tokens(&render_text_map(&summary, true));
    summary
}

fn fit_budget(
    scan: &ProjectScan,
    full: View,
    tokens: usize,
    render: &dyn Fn(&MapSummary) -> String,
) -> MapSummary {
    let summary = summarize(scan, full);
    let needed = estimate_tokens(&render(&summary));
    if needed <= tokens {
        return summary;
    }
    let mut views = Vec::new();
    let mut view = full;
    for max_symbols in [8, 5, 3, 1, 0] {
        view.max_symbols = full.max_symbols.min(max_symbols);
        views.push(view);
    }
    for max_entries in [8, 4, 2] {
        view.max_entries = full.max_entries.min(max_entries);
        views.push(view);
    }
    for max_depth in [3, 2, 1] {
        view.max_depth = full.max_depth.min(max_depth);
        views.push(view);
    }

    let mut smallest = summary;
    for view in views {
        smallest = summarize(scan, view);
        smallest.budget_note = Some(format!(
            "reduced to fit --budget {}; the full map needs --budget {}",
            tokens, needed
        ));
        if estimate_tokens(&render(&smallest)) <= tokens {
            return smallest;
        }
    }
    smallest.budget_note = Some(format!(
        "--budget {} is too small, this is the smallest map; the full map needs --budget {}",
        tokens, needed
    ));
    smallest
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

    let hidden: usize = summary.hidden_symbols.values().sum();
    if summary.symbols.values().any(|list| !list.is_empty()) {
        out.push_str("\nSYMBOLS:\n");
        for (file, symbols) in &summary.symbols {
            let mut names: Vec<String> = symbols
                .iter()
                .map(|s| format!("{}:{}", s.name, format_range(s.start, s.end)))
                .collect();
            if let Some(count) = summary.hidden_symbols.get(file) {
                names.push(format!("(+{})", count));
            }
            out.push_str(&format!("  {}: {}\n", file, names.join(", ")));
        }
    }
    if hidden > 0 && summary.budget_note.is_none() {
        out.push_str(&format!(
            "... (+{} symbols hidden; show all with --max-symbols 0)\n",
            hidden
        ));
    }
    if !summary.syntax_errors.is_empty() {
        out.push_str(&format!(
            "! syntax errors, symbols may be incomplete: {}\n",
            summary.syntax_errors.join(", ")
        ));
    }
    if let Some(ref note) = summary.budget_note {
        if hidden > 0 {
            out.push_str(&format!("... (+{} symbols hidden)\n", hidden));
        }
        out.push_str(&format!("... ({})\n", note));
    }

    out
}

fn count_files(rel: &str, children: &BTreeMap<String, (Vec<String>, Vec<String>)>) -> usize {
    let Some((dirs, files)) = children.get(rel) else {
        return 0;
    };
    let nested: usize = dirs
        .iter()
        .map(|dir| count_files(&format!("{}/{}", rel, dir), children))
        .sum();
    files.len() + nested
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
        let next_rel = if parent_rel.is_empty() {
            name.clone()
        } else {
            format!("{}/{}", parent_rel, name)
        };
        let below = if depth + 1 >= max_depth {
            count_files(&next_rel, children)
        } else {
            0
        };
        if below > 0 {
            out.push_str(&format!(
                "{}{}{}/ (+{} files below --max-depth)\n",
                prefix, connector, name, below
            ));
        } else {
            out.push_str(&format!("{}{}{}/\n", prefix, connector, name));
        }
        let next_prefix = if is_last {
            format!("{}    ", prefix)
        } else {
            format!("{}│   ", prefix)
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
