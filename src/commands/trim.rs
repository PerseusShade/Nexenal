use crate::config::Config;
use crate::matcher::{FilterMatcher, collect_files};
use std::fs;
use std::io;
use std::path::Path;

const MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;

pub fn execute(
    ext: String,
    dir: String,
    ignore: Vec<String>,
    dry_run: bool,
    quiet: bool,
    config: &Config,
) -> io::Result<()> {
    let root = Path::new(&dir);
    let matcher = FilterMatcher::new(&config.global.ignore, &ignore);

    if !quiet {
        println!(
            "Nexenal [Trim] normalizing whitespace and line endings (ext: '{}', dry-run: {})...",
            ext, dry_run
        );
    }

    let clean_ext = ext.trim_start_matches('.');
    let mut files_modified = 0usize;
    let mut total_lines_trimmed = 0usize;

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

        let (changed, trimmed_count) = trim_file(&path, dry_run)?;
        if changed {
            if !quiet {
                let rel_path = path.strip_prefix(root).unwrap_or(&path);
                println!(
                    "  [TRIMMED] {} ({} line(s))",
                    rel_path.display(),
                    trimmed_count
                );
            }
            files_modified += 1;
            total_lines_trimmed += trimmed_count;
        }
    }

    if !quiet {
        println!(
            "Completed: {} line(s) trimmed across {} file(s).{}",
            total_lines_trimmed,
            files_modified,
            if dry_run {
                " (DRY RUN - no files changed)"
            } else {
                ""
            }
        );
    }

    Ok(())
}

fn trim_file(path: &Path, dry_run: bool) -> io::Result<(bool, usize)> {
    if let Ok(meta) = fs::metadata(path)
        && meta.len() > MAX_FILE_BYTES
    {
        return Ok((false, 0));
    }

    let content = match fs::read_to_string(path) {
        Ok(c) => c,
        Err(_) => return Ok((false, 0)),
    };

    if content.is_empty() {
        return Ok((false, 0));
    }

    let mut lines_trimmed = 0usize;
    let mut cleaned_lines: Vec<&str> = Vec::new();
    let had_crlf = content.contains("\r\n");

    for line in content.lines() {
        let trimmed = line.trim_end();
        if trimmed.len() != line.len() {
            lines_trimmed += 1;
        }
        cleaned_lines.push(trimmed);
    }

    let mut new_content = cleaned_lines.join("\n");
    if !new_content.is_empty() {
        new_content.push('\n');
    }

    if new_content != content {
        if !dry_run {
            fs::write(path, new_content)?;
        }
        let reported_lines = if lines_trimmed > 0 {
            lines_trimmed
        } else if had_crlf {
            cleaned_lines.len()
        } else {
            1
        };
        Ok((true, reported_lines))
    } else {
        Ok((false, 0))
    }
}
