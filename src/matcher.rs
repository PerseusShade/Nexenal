use crate::output::normalize_rel_path;
use globset::{Glob, GlobSet, GlobSetBuilder};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Clone)]
pub struct FilterMatcher {
    glob_set: GlobSet,
    literal_ignores: Vec<String>,
}

impl FilterMatcher {
    pub fn new(config_ignores: &[String], extra_ignores: &[String]) -> Self {
        let mut builder = GlobSetBuilder::new();
        let mut literal_ignores = Vec::new();

        for pattern in config_ignores.iter().chain(extra_ignores.iter()) {
            let p = pattern.trim();
            if p.is_empty() || p.starts_with("//") || p.starts_with('#') {
                continue;
            }

            let clean_p = p.trim_end_matches('/').replace('\\', "/");
            if clean_p.is_empty() {
                continue;
            }
            literal_ignores.push(clean_p.clone());

            let variants = if clean_p.contains('*') || clean_p.contains('/') {
                vec![
                    clean_p.clone(),
                    format!("**/{}", clean_p),
                    format!("{}/**", clean_p),
                    format!("**/{}/**", clean_p),
                ]
            } else {
                vec![
                    clean_p.clone(),
                    format!("**/{}", clean_p),
                    format!("**/{}/**", clean_p),
                ]
            };

            for v in variants {
                if let Ok(glob) = Glob::new(&v) {
                    builder.add(glob);
                }
            }
        }

        Self {
            glob_set: builder.build().unwrap_or_default(),
            literal_ignores,
        }
    }

    pub fn should_ignore(&self, path: &Path) -> bool {
        let rel = normalize_rel_path(path);
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();

        if self
            .literal_ignores
            .iter()
            .any(|lit| lit == &name || lit == &rel)
        {
            return true;
        }

        self.glob_set.is_match(Path::new(&rel))
            || self.glob_set.is_match(&rel)
            || self.glob_set.is_match(&name)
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
    for raw in patterns {
        let trimmed = raw.trim().replace('\\', "/");
        if trimmed.is_empty() {
            continue;
        }
        let cleaned = trimmed.trim_start_matches("./");
        let glob = Glob::new(cleaned)
            .map_err(|e| format!("Invalid glob pattern '{}': {}", raw, e))?;
        builder.add(glob);
        if !cleaned.contains('/')
            && !cleaned.starts_with("**/")
            && let Ok(nested) = Glob::new(&format!("**/{}", cleaned))
        {
            builder.add(nested);
        }
    }
    builder
        .build()
        .map_err(|e| format!("Failed to compile glob set: {}", e))
}

pub fn collect_files(root: &Path, matcher: &FilterMatcher) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let walker = WalkDir::new(root)
        .follow_links(false)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            !matcher.should_ignore_rel(root, entry.path())
        });

    for entry in walker.flatten() {
        if entry.file_type().is_file() {
            files.push(entry.into_path());
        }
    }

    files.sort();
    files
}

pub fn expand_globs(
    root: &Path,
    includes: &[String],
    excludes: &[String],
    matcher: &FilterMatcher,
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
    for file in collect_files(root, matcher) {
        let rel = file.strip_prefix(root).unwrap_or(&file);
        let rel_norm = normalize_rel_path(rel);
        let rel_path = Path::new(&rel_norm);

        let inc_ok = match &include_set {
            Some(set) => set.is_match(rel_path) || set.is_match(&rel_norm),
            None => true,
        };
        if !inc_ok {
            continue;
        }

        let exc_hit = match &exclude_set {
            Some(set) => set.is_match(rel_path) || set.is_match(&rel_norm),
            None => false,
        };
        if exc_hit {
            continue;
        }

        matched.insert(file);
    }

    Ok(matched.into_iter().collect())
}
