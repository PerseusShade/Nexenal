use crate::output::normalize_rel_path;
use globset::{Candidate, Glob, GlobSet, GlobSetBuilder};
use ignore::{WalkBuilder, WalkState};
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

struct LocalFlush<'a, T> {
    local: Vec<T>,
    target: &'a Mutex<Vec<T>>,
}

impl<'a, T> LocalFlush<'a, T> {
    fn new(target: &'a Mutex<Vec<T>>) -> Self {
        Self {
            local: Vec::new(),
            target,
        }
    }

    fn push(&mut self, item: T) {
        self.local.push(item);
        if self.local.len() >= 256 {
            let mut guard = self.target.lock().unwrap();
            guard.append(&mut self.local);
        }
    }
}

impl<T> Drop for LocalFlush<'_, T> {
    fn drop(&mut self) {
        if !self.local.is_empty() {
            let mut guard = self.target.lock().unwrap();
            guard.append(&mut self.local);
        }
    }
}

#[derive(Clone)]
pub struct FilterMatcher {
    glob_set: GlobSet,
    has_globs: bool,
    literal_names: HashSet<String>,
    ext_ignores: HashSet<String>,
}

fn has_glob_meta(s: &str) -> bool {
    s.bytes()
        .any(|b| matches!(b, b'*' | b'?' | b'[' | b']' | b'{' | b'}'))
}

impl FilterMatcher {
    pub fn new(config_ignores: &[String], extra_ignores: &[String]) -> Self {
        let mut builder = GlobSetBuilder::new();
        let mut literal_names = HashSet::new();
        let mut ext_ignores = HashSet::new();
        let mut compiled_globs = HashSet::new();
        let mut has_globs = false;

        let mut add_glob = |pattern: String| {
            if compiled_globs.insert(pattern.clone())
                && let Ok(glob) = Glob::new(&pattern)
            {
                builder.add(glob);
                has_globs = true;
            }
        };

        for pattern in config_ignores.iter().chain(extra_ignores.iter()) {
            let p = pattern.trim();
            if p.is_empty() || p.starts_with("//") || p.starts_with('#') {
                continue;
            }

            let clean_p = p
                .replace('\\', "/")
                .trim_start_matches("./")
                .trim_end_matches('/')
                .to_string();
            if clean_p.is_empty() {
                continue;
            }

            if !clean_p.contains('/') && !has_glob_meta(&clean_p) {
                literal_names.insert(clean_p);
                continue;
            }

            if let Some(ext) = clean_p.strip_prefix("*.")
                && !ext.is_empty()
                && !ext.contains('/')
                && !ext.contains('.')
                && !has_glob_meta(ext)
            {
                ext_ignores.insert(ext.to_string());
                continue;
            }

            if !clean_p.contains('/') {
                add_glob(format!("**/{}", clean_p));
                add_glob(format!("**/{}/**", clean_p));
            } else {
                add_glob(clean_p.clone());
                if !clean_p.ends_with("/**") {
                    add_glob(format!("{}/**", clean_p));
                }
                if !clean_p.starts_with("**/") {
                    add_glob(format!("**/{}", clean_p));
                    if !clean_p.ends_with("/**") {
                        add_glob(format!("**/{}/**", clean_p));
                    }
                }
            }
        }

        Self {
            glob_set: builder.build().unwrap_or_default(),
            has_globs,
            literal_names,
            ext_ignores,
        }
    }

    pub fn should_ignore(&self, path: &Path) -> bool {
        let rel = normalize_rel_path(path);
        if rel.is_empty() {
            return false;
        }

        for segment in rel.split('/') {
            if self.literal_names.contains(segment) {
                return true;
            }
            if !self.ext_ignores.is_empty()
                && let Some((_, ext)) = segment.rsplit_once('.')
                && self.ext_ignores.contains(ext)
            {
                return true;
            }
        }

        if self.has_globs {
            let candidate = Candidate::new(&rel);
            return self.glob_set.is_match_candidate(&candidate);
        }

        false
    }

    pub fn should_ignore_rel(&self, root: &Path, full_path: &Path) -> bool {
        let rel = full_path.strip_prefix(root).unwrap_or(full_path);
        if rel.as_os_str().is_empty() {
            return false;
        }
        self.should_ignore(rel)
    }
}

pub fn build_glob_set(patterns: &[String]) -> Result<GlobSet, String> {
    let mut builder = GlobSetBuilder::new();
    let mut seen = HashSet::new();
    for raw in patterns {
        let trimmed = raw.trim().replace('\\', "/");
        if trimmed.is_empty() {
            continue;
        }
        let cleaned = trimmed.trim_start_matches("./");
        if seen.insert(cleaned.to_string()) {
            let glob = Glob::new(cleaned)
                .map_err(|e| format!("Invalid glob pattern '{}': {}", raw, e))?;
            builder.add(glob);
        }
        if !cleaned.contains('/') && !cleaned.starts_with("**/") {
            let nested_pat = format!("**/{}", cleaned);
            if seen.insert(nested_pat.clone())
                && let Ok(nested) = Glob::new(&nested_pat)
            {
                builder.add(nested);
            }
        }
    }
    builder
        .build()
        .map_err(|e| format!("Failed to compile glob set: {}", e))
}

#[derive(Debug, Clone)]
pub struct WalkEntry {
    pub path: PathBuf,
    pub rel_path: String,
    pub is_dir: bool,
    pub depth: usize,
}

fn configure_walk_builder(
    root: &Path,
    matcher: &FilterMatcher,
    respect_gitignore: bool,
    max_depth: Option<usize>,
) -> WalkBuilder {
    let mut builder = WalkBuilder::new(root);
    builder
        .hidden(false)
        .follow_links(false)
        .standard_filters(false);

    if let Some(depth) = max_depth {
        builder.max_depth(Some(depth));
    }

    if respect_gitignore {
        builder
            .ignore(true)
            .git_ignore(true)
            .git_global(true)
            .git_exclude(true)
            .parents(true)
            .require_git(false);
    }

    let root_owned = root.to_path_buf();
    let matcher_owned = matcher.clone();
    builder.filter_entry(move |entry| {
        if entry.depth() == 0 {
            return true;
        }
        !matcher_owned.should_ignore_rel(&root_owned, entry.path())
    });

    builder
}

pub fn collect_entries(
    root: &Path,
    matcher: &FilterMatcher,
    respect_gitignore: bool,
    max_depth: Option<usize>,
) -> Vec<WalkEntry> {
    let mut builder = configure_walk_builder(root, matcher, respect_gitignore, max_depth);
    let threads = std::thread::available_parallelism()
        .map(|n| n.get().min(8))
        .unwrap_or(4);
    builder.threads(threads);

    let collected: Mutex<Vec<WalkEntry>> = Mutex::new(Vec::new());
    let root_ref = root;

    builder.build_parallel().run(|| {
        let mut flusher = LocalFlush::new(&collected);
        Box::new(move |result| {
            if let Ok(entry) = result
                && entry.depth() > 0
            {
                let is_dir = entry
                    .file_type()
                    .map(|ft| ft.is_dir())
                    .unwrap_or(false);
                let path = entry.into_path();
                let rel = path.strip_prefix(root_ref).unwrap_or(&path);
                let rel_path = normalize_rel_path(rel);
                if !rel_path.is_empty() {
                    let depth = rel_path.matches('/').count() + 1;
                    flusher.push(WalkEntry {
                        path,
                        rel_path,
                        is_dir,
                        depth,
                    });
                }
            }
            WalkState::Continue
        })
    });

    let mut entries = collected.into_inner().unwrap();
    entries.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    entries
}

pub fn collect_files(root: &Path, matcher: &FilterMatcher) -> Vec<PathBuf> {
    collect_files_with_gitignore(root, matcher, true)
}

pub fn collect_files_with_gitignore(
    root: &Path,
    matcher: &FilterMatcher,
    respect_gitignore: bool,
) -> Vec<PathBuf> {
    let mut builder = configure_walk_builder(root, matcher, respect_gitignore, None);
    let threads = std::thread::available_parallelism()
        .map(|n| n.get().min(8))
        .unwrap_or(4);
    builder.threads(threads);

    let collected: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

    builder.build_parallel().run(|| {
        let mut flusher = LocalFlush::new(&collected);
        Box::new(move |result| {
            if let Ok(entry) = result
                && entry.depth() > 0
                && entry.file_type().map(|ft| ft.is_file()).unwrap_or(false)
            {
                flusher.push(entry.into_path());
            }
            WalkState::Continue
        })
    });

    let mut files = collected.into_inner().unwrap();
    files.sort();
    files
}

const INPUT_SKIPPED_DIRS: [&str; 5] = [".git", ".nexenal", "node_modules", "target", "__pycache__"];

pub fn expand_inputs(root: &Path, patterns: &[String]) -> Result<Vec<PathBuf>, String> {
    if patterns.is_empty() {
        return Ok(Vec::new());
    }
    let set = build_glob_set(patterns)?;
    let mut matched = BTreeSet::new();
    let mut named_segments = HashSet::new();
    for raw in patterns {
        let clean = raw.trim().replace('\\', "/");
        let clean = clean.trim_start_matches("./");
        named_segments.extend(clean.split('/').map(String::from));
        if !clean.is_empty() && !has_glob_meta(clean) {
            let literal = root.join(clean);
            if literal.is_file() {
                matched.insert(literal);
            }
        }
    }

    let mut builder = WalkBuilder::new(root);
    builder
        .standard_filters(false)
        .hidden(false)
        .follow_links(false)
        .ignore(true)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .parents(true)
        .require_git(false)
        .filter_entry(move |entry| {
            let is_dir = entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false);
            let name = entry.file_name().to_string_lossy();
            entry.depth() == 0
                || !is_dir
                || !INPUT_SKIPPED_DIRS.contains(&name.as_ref())
                || named_segments.contains(name.as_ref())
        });

    for entry in builder.build().flatten() {
        if !entry.file_type().map(|ft| ft.is_file()).unwrap_or(false) {
            continue;
        }
        let path = entry.into_path();
        let rel = normalize_rel_path(path.strip_prefix(root).unwrap_or(&path));
        if set.is_match(&rel) {
            matched.insert(path);
        }
    }

    Ok(matched.into_iter().collect())
}

pub fn expand_globs(
    root: &Path,
    includes: &[String],
    excludes: &[String],
    matcher: &FilterMatcher,
) -> Result<Vec<PathBuf>, String> {
    expand_globs_with_gitignore(root, includes, excludes, matcher, true)
}

pub fn expand_globs_with_gitignore(
    root: &Path,
    includes: &[String],
    excludes: &[String],
    matcher: &FilterMatcher,
    respect_gitignore: bool,
) -> Result<Vec<PathBuf>, String> {
    let include_set = if includes.is_empty() {
        None
    } else {
        Some(build_glob_set(includes)?)
    };
    let exclude_set = if excludes.is_empty() {
        None
    } else {
        Some(build_glob_set(excludes)?)
    };

    let mut matched = BTreeSet::new();
    for file in collect_files_with_gitignore(root, matcher, respect_gitignore) {
        let rel = file.strip_prefix(root).unwrap_or(&file);
        let rel_norm = normalize_rel_path(rel);
        let candidate = Candidate::new(&rel_norm);

        let inc_ok = match &include_set {
            Some(set) => set.is_match_candidate(&candidate),
            None => true,
        };
        if !inc_ok {
            continue;
        }

        let exc_hit = match &exclude_set {
            Some(set) => set.is_match_candidate(&candidate),
            None => false,
        };
        if exc_hit {
            continue;
        }

        matched.insert(file);
    }

    Ok(matched.into_iter().collect())
}
