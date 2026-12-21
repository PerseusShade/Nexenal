use crate::matcher::{FilterMatcher, collect_files};
use crate::output::{OutputMode, normalize_rel_path};
use crate::updater::copy_to_clipboard;
use regex::Regex;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::Path;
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
    pub output: Option<String>,
    pub clipboard: bool,
    pub ignore: Vec<String>,
    pub mode: OutputMode,
}

pub fn execute(opts: MapOptions, base_ignores: &[String]) -> io::Result<()> {
    let root = Path::new(&opts.dir);
    let matcher = FilterMatcher::new(base_ignores, &opts.ignore);
    let summary = build_map(root, &matcher, opts.max_depth, opts.max_entries, opts.symbols)?;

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
    let abs = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let project = abs
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".to_string());

    let files = collect_files(root, matcher);
    let stacks = detect_stacks(root, &files);

    let mut total_lines = 0usize;
    let mut symbols: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for path in &files {
        if let Ok(meta) = fs::metadata(path)
            && meta.len() > 2 * 1024 * 1024
        {
            continue;
        }
        if let Ok(content) = fs::read_to_string(path) {
            total_lines += content.lines().count();
            if include_symbols {
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let extracted = extract_symbols(&ext, &content);
                if !extracted.is_empty() {
                    let rel = normalize_rel_path(path.strip_prefix(root).unwrap_or(path));
                    symbols.insert(rel, extracted);
                }
            }
        }
    }

    let mut tree = format!("{}/\n", project);
    render_compact_tree(root, "", 0, max_depth, max_entries, &mut tree, matcher)?;

    let approx_chars = tree.len()
        + symbols
            .iter()
            .map(|(k, v)| k.len() + v.iter().map(|s| s.len() + 2).sum::<usize>())
            .sum::<usize>();
    let estimated_tokens = (approx_chars / 4).max(1);

    Ok(MapSummary {
        project,
        stacks,
        files: files.len(),
        total_lines,
        estimated_tokens,
        tree,
        symbols,
    })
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
    dir: &Path,
    prefix: &str,
    depth: usize,
    max_depth: usize,
    max_entries: usize,
    out: &mut String,
    matcher: &FilterMatcher,
) -> io::Result<()> {
    if depth >= max_depth {
        return Ok(());
    }

    let mut entries: Vec<_> = fs::read_dir(dir)?
        .filter_map(Result::ok)
        .filter(|e| !matcher.should_ignore(&e.path()))
        .collect();

    entries.sort_by(|a, b| {
        let a_dir = a.file_type().map(|t| t.is_dir()).unwrap_or(false);
        let b_dir = b.file_type().map(|t| t.is_dir()).unwrap_or(false);
        b_dir.cmp(&a_dir).then(a.file_name().cmp(&b.file_name()))
    });

    let dirs: Vec<_> = entries
        .iter()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .collect();
    let files: Vec<_> = entries
        .iter()
        .filter(|e| !e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .collect();

    let collapse_files = files.len() > max_entries;
    let visible_files = if collapse_files {
        max_entries.min(files.len())
    } else {
        files.len()
    };
    let hidden_count = files.len().saturating_sub(visible_files);
    let total_rows = dirs.len() + visible_files + usize::from(hidden_count > 0);

    let mut row_idx = 0usize;

    for entry in &dirs {
        row_idx += 1;
        let is_last = row_idx == total_rows;
        let connector = if is_last { "└── " } else { "├── " };
        let name = entry.file_name().to_string_lossy().into_owned();
        out.push_str(&format!("{}{}{}/\n", prefix, connector, name));
        let next_prefix = if is_last {
            format!("{}    ", prefix)
        } else {
            format!("{}│   ", prefix)
        };
        render_compact_tree(
            &entry.path(),
            &next_prefix,
            depth + 1,
            max_depth,
            max_entries,
            out,
            matcher,
        )?;
    }

    for entry in files.iter().take(visible_files) {
        row_idx += 1;
        let is_last = row_idx == total_rows;
        let connector = if is_last { "└── " } else { "├── " };
        let name = entry.file_name().to_string_lossy().into_owned();
        out.push_str(&format!("{}{}{}\n", prefix, connector, name));
    }

    if hidden_count > 0 {
        let mut ext_counts: BTreeMap<String, usize> = BTreeMap::new();
        for entry in files.iter().skip(visible_files) {
            let ext = entry
                .path()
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
            hidden_count,
            breakdown.join(", ")
        ));
    }

    Ok(())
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
