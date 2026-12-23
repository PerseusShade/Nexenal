use crate::budget::{Limit, fit_lines};
use crate::git::{git_prefix, read_blobs, run_git, split_nul, strip_git_prefix, untracked_files};
use crate::matcher::FilterMatcher;
use crate::output::{OutputMode, emit, normalize_rel_path, shell_quote};
use crate::symbols::{Lang, Symbol, extract};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const MAX_UNTRACKED_BYTES: u64 = 2 * 1024 * 1024;
const MAX_LISTED_FILES: usize = 8;
const DEFAULT_PATCH_LINES: usize = 400;
const MIN_PATCH_LINES: usize = 8;

#[derive(Debug, Clone, Default, Serialize)]
pub struct DiffFileStat {
    pub status: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub insertions: usize,
    pub deletions: usize,
    pub binary: bool,
    pub patch_lines: usize,
    pub patch_shown: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbols: Option<SymbolChanges>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SymbolChanges {
    pub added: Vec<String>,
    pub modified: Vec<String>,
    pub removed: Vec<String>,
    pub outside_symbols: bool,
    pub syntax_errors: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct DiffReport {
    pub clean: bool,
    pub files_changed: usize,
    pub files_ignored: usize,
    pub insertions: usize,
    pub deletions: usize,
    pub files: Vec<DiffFileStat>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unchanged_paths: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub patch: Option<String>,
    pub truncated_lines: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_command: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DiffOptions {
    pub dir: String,
    pub paths: Vec<String>,
    pub staged: bool,
    pub base: Option<String>,
    pub stat_only: bool,
    pub symbols: bool,
    pub max_lines: Option<usize>,
    pub budget: Option<usize>,
    pub ignore: Vec<String>,
    pub mode: OutputMode,
}

struct Change {
    status: String,
    path: String,
    old_path: Option<String>,
    old_blob: String,
    new_blob: String,
}

pub fn execute(opts: DiffOptions, base_ignores: &[String]) -> Result<(), String> {
    let matcher = FilterMatcher::new(base_ignores, &opts.ignore);
    let report = build_diff_report(&opts, &matcher)?;
    let text = render_diff_report(&report, opts.mode);
    emit(&text);
    Ok(())
}

pub fn build_diff_report(
    opts: &DiffOptions,
    matcher: &FilterMatcher,
) -> Result<DiffReport, String> {
    let root = Path::new(&opts.dir);
    let prefix = git_prefix(root)?;
    let mut base_args: Vec<String> = [
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--find-renames",
        "--src-prefix=a/",
        "--dst-prefix=b/",
    ]
    .map(String::from)
    .to_vec();
    if opts.staged {
        base_args.push("--cached".to_string());
    }
    if let Some(ref name) = opts.base {
        if name.starts_with('-') {
            return Err(format!("Invalid git ref '{}'", name));
        }
        base_args.push(name.clone());
    }

    let mut changes = collect_changes(root, &base_args, &prefix)?;
    let numstat = collect_numstat(root, &base_args, &prefix)?;
    let compares_commits = opts.base.as_deref().is_some_and(|b| b.contains(".."));
    if !opts.staged && !compares_commits {
        for path in untracked_files(root)? {
            changes.entry(path.clone()).or_insert(Change {
                status: "?".to_string(),
                path,
                old_path: None,
                old_blob: String::new(),
                new_blob: String::new(),
            });
        }
    }

    let wanted: Vec<String> = opts
        .paths
        .iter()
        .map(|p| {
            normalize_rel_path(Path::new(p))
                .trim_end_matches('/')
                .to_string()
        })
        .collect();
    let selects = |filter: &str, change: &Change| {
        [Some(&change.path), change.old_path.as_ref()]
            .into_iter()
            .flatten()
            .any(|p| {
                filter == "."
                    || p == filter
                    || p.strip_prefix(filter)
                        .is_some_and(|rest| rest.starts_with('/'))
            })
    };
    let mut unchanged_paths = Vec::new();
    for filter in &wanted {
        if !changes.values().any(|c| selects(filter, c)) {
            if !root.join(filter).exists() {
                return Err(format!("'{}' does not exist and has no change", filter));
            }
            unchanged_paths.push(filter.clone());
        }
    }

    let mut report = DiffReport {
        unchanged_paths,
        ..DiffReport::default()
    };
    let mut kept: Vec<Change> = Vec::new();
    for (_, change) in changes {
        if !wanted.is_empty() && !wanted.iter().any(|f| selects(f, &change)) {
            continue;
        }
        if !wanted.contains(&change.path) && matcher.should_ignore(Path::new(&change.path)) {
            report.files_ignored += 1;
            continue;
        }
        kept.push(change);
    }

    let mut sections: Vec<Vec<String>> = Vec::with_capacity(kept.len());
    let mut patches = if opts.stat_only || opts.symbols {
        BTreeMap::new()
    } else {
        collect_patches(root, &base_args, &prefix, &kept)?
    };
    for change in &kept {
        let mut stat = DiffFileStat {
            status: change.status.clone(),
            path: change.path.clone(),
            old_path: change.old_path.clone(),
            ..DiffFileStat::default()
        };
        let mut section = Vec::new();
        if change.status == "?" {
            match read_untracked(&root.join(&change.path)) {
                Some(content) => {
                    let lines: Vec<&str> = content.lines().collect();
                    stat.insertions = lines.len();
                    section.push(format!("--- {} (new file)", change.path));
                    section.extend(lines.iter().map(|l| format!("+{}", l)));
                }
                None => stat.binary = true,
            }
        } else {
            let counts = numstat.get(&change.path).copied().unwrap_or_default();
            (stat.insertions, stat.deletions, stat.binary) = counts;
            if let Some(raw) = patches.remove(&change.path) {
                let text = if opts.mode == OutputMode::Ai {
                    compact_unified_diff(&raw)
                } else {
                    raw
                };
                section.extend(text.lines().map(String::from));
            }
        }
        if opts.stat_only || opts.symbols {
            section.clear();
        }
        stat.patch_lines = section.len();
        report.insertions += stat.insertions;
        report.deletions += stat.deletions;
        report.files.push(stat);
        sections.push(section);
    }

    if opts.symbols {
        attach_symbol_changes(root, &kept, &mut report)?;
    }

    let limit = match (opts.budget, opts.max_lines) {
        (Some(tokens), None) => {
            let listing = render_diff_report(&report, opts.mode);
            Limit::Tokens(tokens.saturating_sub(crate::budget::estimate_tokens(&listing)))
        }
        (_, Some(lines)) => Limit::Lines(lines),
        (None, None) => Limit::Lines(DEFAULT_PATCH_LINES),
    };
    let blocks: Vec<Vec<&str>> = sections
        .iter()
        .map(|s| s.iter().map(String::as_str).collect())
        .collect();
    let shown = fit_lines(&blocks, limit, MIN_PATCH_LINES);
    let mut patch = String::new();
    for ((stat, block), count) in report.files.iter_mut().zip(&blocks).zip(shown) {
        stat.patch_shown = count;
        report.truncated_lines += block.len() - count;
        for line in &block[..count] {
            patch.push_str(line);
            patch.push('\n');
        }
    }
    report.patch = (!patch.is_empty()).then_some(patch);
    report.next_command = next_command(opts, &report.files);
    report.files_changed = report.files.len();
    report.clean = report.files.is_empty();
    Ok(report)
}

fn next_command(opts: &DiffOptions, files: &[DiffFileStat]) -> Option<String> {
    let cut: Vec<&DiffFileStat> = files
        .iter()
        .filter(|f| f.patch_shown < f.patch_lines)
        .collect();
    if cut.is_empty() {
        return None;
    }
    let mut command = String::from("nexenal diff");
    if opts.mode == OutputMode::Ai {
        command.push_str(" --ai");
    }
    if opts.dir != "." {
        command.push_str(&format!(" --dir {}", shell_quote(&opts.dir)));
    }
    if opts.staged {
        command.push_str(" --staged");
    }
    if let Some(ref base) = opts.base {
        command.push_str(&format!(" --base {}", shell_quote(base)));
    }
    for pattern in &opts.ignore {
        command.push_str(&format!(" --ignore {}", shell_quote(pattern)));
    }
    if cut.len() <= MAX_LISTED_FILES {
        let lines: usize = cut.iter().map(|f| f.patch_lines).sum();
        command.push_str(&format!(" --max-lines {}", lines));
        for file in cut {
            command.push_str(&format!(" {}", shell_quote(&file.path)));
        }
    } else {
        let lines: usize = files.iter().map(|f| f.patch_lines).sum();
        command.push_str(&format!(" --max-lines {}", lines));
        for path in &opts.paths {
            command.push_str(&format!(" {}", shell_quote(path)));
        }
    }
    Some(command)
}

fn with_args(base_args: &[String], extra: &[&str]) -> Vec<String> {
    let mut args = base_args.to_vec();
    args.extend(extra.iter().map(|a| a.to_string()));
    args
}

fn collect_changes(
    root: &Path,
    base_args: &[String],
    prefix: &str,
) -> Result<BTreeMap<String, Change>, String> {
    let out = run_git(
        root,
        &with_args(base_args, &["--raw", "--no-abbrev", "-z", "--", "."]),
    )?;
    let mut parts = split_nul(&out).into_iter();
    let mut changes = BTreeMap::new();
    while let Some(header) = parts.next() {
        let fields: Vec<&str> = header.trim_start_matches(':').split(' ').collect();
        let [_, _, old_blob, new_blob, code] = fields[..] else {
            return Err(format!("Unexpected git diff output: '{}'", header));
        };
        let status = code.chars().next().unwrap_or('M').to_string();
        let first = parts.next().unwrap_or_default();
        let (old, new) = if matches!(status.as_str(), "R" | "C") {
            (Some(first), parts.next().unwrap_or_default())
        } else {
            (None, first)
        };
        let Some(path) = strip_git_prefix(&new, prefix) else {
            continue;
        };
        changes.entry(path.clone()).or_insert(Change {
            status,
            path,
            old_path: old.and_then(|o| strip_git_prefix(&o, prefix)),
            old_blob: old_blob.to_string(),
            new_blob: new_blob.to_string(),
        });
    }
    Ok(changes)
}

fn collect_numstat(
    root: &Path,
    base_args: &[String],
    prefix: &str,
) -> Result<BTreeMap<String, (usize, usize, bool)>, String> {
    let out = run_git(root, &with_args(base_args, &["--numstat", "-z", "--", "."]))?;
    let mut parts = split_nul(&out).into_iter();
    let mut map = BTreeMap::new();
    while let Some(record) = parts.next() {
        let mut fields = record.splitn(3, '\t');
        let ins = fields.next().unwrap_or_default();
        let del = fields.next().unwrap_or_default();
        let mut path = fields.next().unwrap_or_default().to_string();
        if path.is_empty() {
            parts.next();
            path = parts.next().unwrap_or_default();
        }
        if let Some(rel) = strip_git_prefix(&path, prefix) {
            let counts = (
                ins.parse().unwrap_or(0),
                del.parse().unwrap_or(0),
                ins == "-",
            );
            map.insert(rel, counts);
        }
    }
    Ok(map)
}

fn collect_patches(
    root: &Path,
    base_args: &[String],
    prefix: &str,
    changes: &[Change],
) -> Result<BTreeMap<String, String>, String> {
    let tracked: Vec<&Change> = changes.iter().filter(|c| c.status != "?").collect();
    let mut patches: BTreeMap<String, String> = BTreeMap::new();
    for chunk in tracked.chunks(60) {
        let mut args = vec![
            "-c".to_string(),
            "core.quotepath=false".to_string(),
            "--literal-pathspecs".to_string(),
        ];
        args.extend(with_args(base_args, &["-U2", "--"]));
        for change in chunk {
            args.push(change.path.clone());
            args.extend(change.old_path.clone());
        }
        let out = run_git(root, &args)?;
        let text = String::from_utf8_lossy(&out);
        for section in split_sections(&text) {
            let header = section.lines().next().unwrap_or("").trim_end_matches('"');
            let owner = chunk
                .iter()
                .filter(|c| {
                    let full = format!("{}{}", prefix, c.path);
                    header.ends_with(&format!(" b/{}", full))
                        || header.ends_with(&format!(" \"b/{}", full))
                        || header == format!("diff --cc {}", full)
                })
                .max_by_key(|c| c.path.len())
                .ok_or_else(|| {
                    format!("Could not match a patch to its file: '{}'", header)
                })?;
            patches
                .entry(owner.path.clone())
                .or_default()
                .push_str(section);
        }
    }
    Ok(patches)
}

fn split_sections(text: &str) -> Vec<&str> {
    let mut starts = Vec::new();
    let mut offset = 0usize;
    for line in text.split_inclusive('\n') {
        if is_file_header(line) {
            starts.push(offset);
        }
        offset += line.len();
    }
    starts
        .iter()
        .enumerate()
        .map(|(i, start)| &text[*start..starts.get(i + 1).copied().unwrap_or(text.len())])
        .collect()
}

fn is_file_header(line: &str) -> bool {
    line.starts_with("diff --git ") || line.starts_with("diff --cc ")
}

fn read_untracked(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > MAX_UNTRACKED_BYTES {
        return None;
    }
    std::fs::read_to_string(path)
        .ok()
        .filter(|c| !c.contains('\0'))
}

pub fn compact_unified_diff(raw: &str) -> String {
    let mut out = String::new();
    let mut in_header = false;
    let mut old_mode = "";
    for line in raw.lines() {
        if is_file_header(line) {
            let rest = line
                .trim_start_matches("diff --git ")
                .trim_start_matches("diff --cc ");
            let file = rest.split(" b/").nth(1).unwrap_or(rest).trim_matches('"');
            out.push_str(&format!("--- {}\n", file));
            in_header = true;
            continue;
        }
        if line.starts_with("@@") {
            in_header = false;
        }
        if in_header {
            if let Some(mode) = line.strip_prefix("old mode ") {
                old_mode = mode;
            } else if let Some(mode) = line.strip_prefix("new mode ") {
                out.push_str(&format!("mode {} -> {}\n", old_mode, mode));
            } else if line.starts_with("Binary files ") {
                out.push_str("(binary)\n");
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn attach_symbol_changes(
    root: &Path,
    changes: &[Change],
    report: &mut DiffReport,
) -> Result<(), String> {
    let is_blob = |id: &String| !id.is_empty() && id.bytes().any(|b| b != b'0');
    let supported: Vec<(usize, Lang)> = changes
        .iter()
        .enumerate()
        .filter(|(i, c)| !report.files[*i].binary && c.status != "U")
        .filter_map(|(i, c)| Lang::from_path(Path::new(&c.path)).map(|lang| (i, lang)))
        .collect();
    let ids: BTreeSet<String> = supported
        .iter()
        .flat_map(|(i, _)| [&changes[*i].old_blob, &changes[*i].new_blob])
        .filter(|id| is_blob(id))
        .cloned()
        .collect();
    let ids: Vec<String> = ids.into_iter().collect();
    let blobs: BTreeMap<String, String> = ids
        .iter()
        .cloned()
        .zip(
            read_blobs(root, &ids)?
                .into_iter()
                .map(|b| String::from_utf8_lossy(&b).into_owned()),
        )
        .collect();

    for (index, lang) in supported {
        let change = &changes[index];
        let old = blobs.get(&change.old_blob).cloned().unwrap_or_default();
        let new = if let Some(text) = blobs.get(&change.new_blob) {
            text.clone()
        } else if change.status == "D" {
            String::new()
        } else {
            let bytes = std::fs::read(root.join(&change.path))
                .map_err(|e| format!("Failed to read '{}': {}", change.path, e))?;
            String::from_utf8_lossy(&bytes).into_owned()
        };
        let old_lang = change
            .old_path
            .as_ref()
            .and_then(|p| Lang::from_path(Path::new(p)))
            .unwrap_or(lang);
        report.files[index].symbols = Some(compare_symbols(old_lang, &old, lang, &new));
    }
    Ok(())
}

pub fn compare_symbols(old_lang: Lang, old: &str, new_lang: Lang, new: &str) -> SymbolChanges {
    let before = extract(old_lang, old);
    let after = extract(new_lang, new);
    let (old_symbols, old_rest) = own_texts(&before.symbols, old);
    let (new_symbols, new_rest) = own_texts(&after.symbols, new);
    let label = |key: &(String, &str, usize), lines: &str| {
        let suffix = if key.2 > 0 {
            format!("#{}", key.2 + 1)
        } else {
            String::new()
        };
        format!("{}{}:{}", key.0, suffix, lines)
    };

    let mut changes = SymbolChanges {
        outside_symbols: old_rest != new_rest,
        syntax_errors: before.syntax_errors || after.syntax_errors,
        ..SymbolChanges::default()
    };
    let mut ordered: Vec<_> = new_symbols.iter().collect();
    ordered.sort_by_key(|(_, (symbol, _))| (symbol.start, symbol.depth));
    for (key, (symbol, text)) in ordered {
        match old_symbols.get(key) {
            None => changes.added.push(label(key, &symbol.range())),
            Some((_, previous)) if previous != text => {
                changes.modified.push(label(key, &symbol.range()));
            }
            Some(_) => {}
        }
    }
    let mut removed: Vec<_> = old_symbols
        .iter()
        .filter(|(key, _)| !new_symbols.contains_key(*key))
        .collect();
    removed.sort_by_key(|(_, (symbol, _))| (symbol.start, symbol.depth));
    changes.removed = removed
        .into_iter()
        .map(|(key, (symbol, _))| label(key, &symbol.range()))
        .collect();
    changes
}

type OwnTexts<'a> = BTreeMap<(String, &'static str, usize), (&'a Symbol, Vec<&'a str>)>;

fn own_texts<'a>(symbols: &'a [Symbol], source: &'a str) -> (OwnTexts<'a>, Vec<&'a str>) {
    let lines: Vec<&str> = source.lines().map(str::trim_end).collect();
    let mut owner: Vec<Option<usize>> = vec![None; lines.len()];
    let mut order: Vec<usize> = (0..symbols.len()).collect();
    order.sort_by_key(|i| symbols[*i].depth);
    for index in order {
        let symbol = &symbols[index];
        let end = symbol.end.min(lines.len());
        for slot in owner.iter_mut().take(end).skip(symbol.start - 1) {
            *slot = Some(index);
        }
    }

    let mut texts: Vec<Vec<&str>> = vec![Vec::new(); symbols.len()];
    let mut rest = Vec::new();
    for (line, slot) in lines.iter().zip(&owner) {
        match slot {
            _ if line.is_empty() => {}
            Some(index) => texts[*index].push(line),
            None => rest.push(*line),
        }
    }
    let mut map = BTreeMap::new();
    let mut seen: BTreeMap<(String, &str), usize> = BTreeMap::new();
    for (symbol, mut text) in symbols.iter().zip(texts) {
        if text.is_empty() {
            text.extend(lines.get(symbol.name_line - 1));
        }
        let ordinal = seen.entry((symbol.full_name(), symbol.kind)).or_default();
        map.insert((symbol.full_name(), symbol.kind, *ordinal), (symbol, text));
        *ordinal += 1;
    }
    (map, rest)
}

fn file_line(file: &DiffFileStat, width: usize) -> String {
    let path = match &file.old_path {
        Some(old) => format!("{} -> {}", old, file.path),
        None => file.path.clone(),
    };
    let mut line = format!("  {} {:<width$} ", file.status, path);
    if file.binary {
        line.push_str("(binary or too large)");
    } else {
        line.push_str(&format!("(+{} -{})", file.insertions, file.deletions));
    }
    if file.patch_shown == 0 && file.patch_lines > 0 {
        line.push_str(&format!(" [patch omitted: {} lines]", file.patch_lines));
    } else if file.patch_shown < file.patch_lines {
        line.push_str(&format!(
            " [patch cut: {} of {} lines]",
            file.patch_shown, file.patch_lines
        ));
    }
    line.push('\n');
    if let Some(ref changes) = file.symbols {
        for (sign, names) in [
            ("+", &changes.added),
            ("~", &changes.modified),
            ("-", &changes.removed),
        ] {
            for name in names {
                line.push_str(&format!("    {} {}\n", sign, name));
            }
        }
        if changes.outside_symbols {
            line.push_str("    ~ (lines outside symbols)\n");
        }
        if changes.syntax_errors {
            line.push_str("    ! syntax errors: this list may be incomplete\n");
        }
    }
    line
}

pub fn render_diff_report(report: &DiffReport, mode: OutputMode) -> String {
    if mode == OutputMode::Json {
        return serde_json::to_string_pretty(report).unwrap_or_default();
    }
    let ai = mode == OutputMode::Ai;
    let mut out = String::new();
    if report.files.is_empty() {
        out.push_str(&match (ai, report.files_ignored) {
            (true, 0) => "OK [diff: clean]\n".to_string(),
            (true, ignored) => format!("OK [diff: clean, {} ignored]\n", ignored),
            (false, ignored) => format!(
                "Working tree diff is clean ({} ignored file(s) filtered).\n",
                ignored
            ),
        });
    } else if ai {
        let ignored = if report.files_ignored > 0 {
            format!(", {} ignored", report.files_ignored)
        } else {
            String::new()
        };
        out.push_str(&format!(
            "DIFF [{} file(s), +{} -{}{}]\n",
            report.files.len(),
            report.insertions,
            report.deletions,
            ignored
        ));
    } else {
        out.push_str(&format!(
            "Nexenal [Diff] {} file(s) (+{} -{}, {} ignored file(s) filtered):\n",
            report.files.len(),
            report.insertions,
            report.deletions,
            report.files_ignored
        ));
    }
    for file in &report.files {
        out.push_str(&file_line(file, if ai { 0 } else { 40 }));
    }
    for path in &report.unchanged_paths {
        out.push_str(&format!("  = {} (no change)\n", path));
    }
    if let Some(ref patch) = report.patch {
        if !ai {
            out.push('\n');
        }
        out.push_str(patch);
    }
    if let Some(ref command) = report.next_command {
        out.push_str(&format!(
            "... (+{} patch lines omitted; see them with: {})\n",
            report.truncated_lines, command
        ));
    }
    out
}
