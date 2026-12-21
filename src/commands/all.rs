use crate::config::Config;
use crate::matcher::{FilterMatcher, collect_files};
use crate::output::clean_windows_verbatim;
use crate::updater::copy_to_clipboard;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

pub struct AllOptions {
    pub ext: String,
    pub dir: String,
    pub output: Option<String>,
    pub ignore: Vec<String>,
    pub stdout: bool,
    pub clipboard: bool,
    pub quiet: bool,
}

pub fn execute(opts: AllOptions, config: &Config) -> io::Result<()> {
    let root = Path::new(&opts.dir);
    let mut extra_ignores = opts.ignore.clone();

    let final_output = opts.output.clone().unwrap_or_else(|| {
        if config.all.default_output.is_empty() {
            "merged_code.txt".to_string()
        } else {
            config.all.default_output.clone()
        }
    });

    extra_ignores.push(final_output.clone());
    extra_ignores.push(config.all.default_output.clone());
    extra_ignores.push("merged_code.txt".to_string());

    let matcher = FilterMatcher::new(&config.global.ignore, &extra_ignores);

    let abs_path = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let clean_scan_path = clean_windows_verbatim(&abs_path);

    if !opts.quiet && !opts.stdout {
        if opts.ext == "*" {
            println!(
                "Nexenal [All] gathering ALL files from {}...",
                clean_scan_path
            );
        } else {
            println!(
                "Nexenal [All] gathering '.{}' files from {}...",
                opts.ext.trim_start_matches('.'),
                clean_scan_path
            );
        }
    }

    let clean_ext = opts.ext.trim_start_matches('.');
    let mut merged_content = String::new();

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

        let relative_path = path.strip_prefix(root).unwrap_or(&path);
        merged_content.push_str(&format!("{} :\n\n", relative_path.display()));
        match fs::read_to_string(&path) {
            Ok(content) => merged_content.push_str(&content),
            Err(e) => merged_content.push_str(&format!("[READ ERROR: {}]", e)),
        }
        merged_content.push_str(&format!("\n{}\n\n", "=".repeat(50)));
    }

    let line_count = merged_content.lines().count();

    if opts.stdout {
        print!("{}", merged_content);
    } else if opts.clipboard {
        if let Err(e) = copy_to_clipboard(&merged_content) {
            if !opts.quiet {
                eprintln!("[ERROR] Failed to copy to clipboard: {}", e);
            }
        } else if !opts.quiet {
            println!(
                "[SUCCESS] Code successfully copied to clipboard! ({} lines copied)",
                line_count
            );
        }
    } else {
        let mut file = File::create(&final_output)?;
        file.write_all(merged_content.as_bytes())?;
        if !opts.quiet {
            println!(
                "Success! Code merged into '{}'. ({} lines)",
                final_output, line_count
            );
        }
    }
    Ok(())
}
