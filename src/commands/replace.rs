use crate::config::{Config, ReplaceRule};
use crate::matcher::{FilterMatcher, collect_files};
use regex::Regex;
use std::fs;
use std::io;
use std::path::Path;

const MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;

pub struct ReplaceOptions {
    pub ext: String,
    pub dir: String,
    pub ignore: Vec<String>,
    pub ruleset: Option<String>,
    pub rule: Option<String>,
    pub find: Option<String>,
    pub replace: Option<String>,
    pub use_regex: bool,
    pub dry_run: bool,
    pub quiet: bool,
}

struct CompiledRule {
    find: String,
    replace: String,
    regex: Option<Regex>,
}

pub fn execute(opts: ReplaceOptions, config: &Config) -> io::Result<()> {
    let root = Path::new(&opts.dir);
    let matcher = FilterMatcher::new(&config.global.ignore, &opts.ignore);

    let mut rules_to_apply: Vec<ReplaceRule> = Vec::new();

    if let Some(rs_name) = opts.ruleset {
        if let Some(rs) = config.replace.rulesets.get(&rs_name) {
            for r_name in &rs.rules {
                if let Some(r) = config.replace.rules.get(r_name) {
                    rules_to_apply.push(r.clone());
                } else if !opts.quiet {
                    eprintln!("[WARN] Rule '{}' in ruleset '{}' not found.", r_name, rs_name);
                }
            }
        } else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("Ruleset '{}' not found in configuration.", rs_name),
            ));
        }
    } else if let Some(r_name) = opts.rule {
        if let Some(r) = config.replace.rules.get(&r_name) {
            rules_to_apply.push(r.clone());
        } else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("Rule '{}' not found in configuration.", r_name),
            ));
        }
    } else if let (Some(f), Some(r)) = (opts.find, opts.replace) {
        rules_to_apply.push(ReplaceRule::new(f, r, !opts.use_regex));
    } else if let Some(rs) = config.replace.rulesets.get("weird-chars") {
        for r_name in &rs.rules {
            if let Some(r) = config.replace.rules.get(r_name) {
                rules_to_apply.push(r.clone());
            }
        }
    } else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "No rules specified. Use --ruleset, --rule, or --find/--replace.",
        ));
    }

    let mut compiled_rules = Vec::with_capacity(rules_to_apply.len());
    for r in rules_to_apply {
        if r.find.is_empty() {
            continue;
        }
        if r.literal {
            if r.find == r.replace {
                continue;
            }
            compiled_rules.push(CompiledRule {
                find: r.find,
                replace: r.replace,
                regex: None,
            });
        } else {
            let re = Regex::new(&r.find).map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("Invalid regex '{}': {}", r.find, e),
                )
            })?;
            compiled_rules.push(CompiledRule {
                find: r.find,
                replace: r.replace,
                regex: Some(re),
            });
        }
    }

    if !opts.quiet {
        println!(
            "Nexenal [Replace] applying {} rule(s) (ext: '{}', dry-run: {})...",
            compiled_rules.len(),
            opts.ext,
            opts.dry_run
        );
    }

    let clean_ext = opts.ext.trim_start_matches('.');
    let mut files_modified = 0usize;
    let mut total_matches = 0usize;

    for path in collect_files(root, &matcher) {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let matches_ext = clean_ext == "*" || name.ends_with(&format!(".{}", clean_ext));
        if !matches_ext {
            continue;
        }

        let count = execute_replacements_in_file(&path, &compiled_rules, opts.dry_run)?;
        if count > 0 {
            if !opts.quiet {
                let rel_path = path.strip_prefix(root).unwrap_or(&path);
                println!(
                    "  [MODIFIED] {} ({} substitutions)",
                    rel_path.display(),
                    count
                );
            }
            files_modified += 1;
            total_matches += count;
        }
    }

    if !opts.quiet {
        println!(
            "Completed: {} substitutions in {} file(s).{}",
            total_matches,
            files_modified,
            if opts.dry_run {
                " (DRY RUN - no files changed)"
            } else {
                ""
            }
        );
    }

    Ok(())
}

fn execute_replacements_in_file(
    path: &Path,
    rules: &[CompiledRule],
    dry_run: bool,
) -> io::Result<usize> {
    if let Ok(meta) = fs::metadata(path)
        && meta.len() > MAX_FILE_BYTES
    {
        return Ok(0);
    }

    let content = match fs::read_to_string(path) {
        Ok(c) => c,
        Err(_) => return Ok(0),
    };

    let mut modified = content.clone();
    let mut total_replacements = 0usize;

    for rule in rules {
        if let Some(ref re) = rule.regex {
            let count = re.find_iter(&modified).count();
            if count > 0 {
                total_replacements += count;
                modified = re
                    .replace_all(&modified, rule.replace.as_str())
                    .into_owned();
            }
        } else if modified.contains(&rule.find) {
            let count = modified.matches(&rule.find).count();
            if count > 0 {
                total_replacements += count;
                modified = modified.replace(&rule.find, &rule.replace);
            }
        }
    }

    if total_replacements > 0 && modified != content && !dry_run {
        fs::write(path, modified)?;
    }

    Ok(total_replacements)
}
