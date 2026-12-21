use crate::config::Config;
use crate::matcher::FilterMatcher;
use crate::output::clean_windows_verbatim;
use crate::updater::copy_to_clipboard;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

pub struct TreeOptions {
    pub dir: String,
    pub output: Option<String>,
    pub ignore: Vec<String>,
    pub max_depth: Option<usize>,
    pub stdout: bool,
    pub clipboard: bool,
    pub quiet: bool,
}

pub fn execute(opts: TreeOptions, config: &Config) -> io::Result<()> {
    let root = Path::new(&opts.dir);
    let matcher = FilterMatcher::new(&config.global.ignore, &opts.ignore);

    let mut tree_content = String::new();
    let abs_path = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let clean_scan_path = clean_windows_verbatim(&abs_path);

    let root_name = abs_path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    tree_content.push_str(&format!("{}/\n", root_name));

    if !opts.quiet && !opts.stdout {
        println!("Nexenal [Tree] scanning: {}", clean_scan_path);
    }
    run_tree(root, "", 0, opts.max_depth, &mut tree_content, &matcher)?;

    let line_count = tree_content.lines().count();

    if opts.stdout {
        print!("{}", tree_content);
    } else if opts.clipboard {
        if let Err(e) = copy_to_clipboard(&tree_content) {
            if !opts.quiet {
                eprintln!("[ERROR] Failed to copy to clipboard: {}", e);
            }
        } else if !opts.quiet {
            println!(
                "[SUCCESS] Architecture copied to clipboard! ({} lines copied)",
                line_count
            );
        }
    } else {
        let final_output = opts.output.unwrap_or_else(|| {
            if config.tree.default_output.is_empty() {
                "struct.txt".to_string()
            } else {
                config.tree.default_output.clone()
            }
        });
        let mut file = File::create(&final_output)?;
        file.write_all(tree_content.as_bytes())?;
        if !opts.quiet {
            println!(
                "Success! Architecture generated in '{}'. ({} lines)",
                final_output, line_count
            );
        }
    }
    Ok(())
}

fn run_tree(
    dir_path: &Path,
    prefix: &str,
    depth: usize,
    max_depth: Option<usize>,
    out: &mut String,
    matcher: &FilterMatcher,
) -> io::Result<()> {
    if let Some(limit) = max_depth
        && depth >= limit
    {
        return Ok(());
    }

    let entries: Vec<_> = fs::read_dir(dir_path)?.filter_map(Result::ok).collect();
    let mut entries: Vec<_> = entries
        .into_iter()
        .filter(|entry| !matcher.should_ignore(&entry.path()))
        .collect();

    entries.sort_by(|a, b| {
        let a_is_dir = a.file_type().map(|ft| ft.is_dir()).unwrap_or(false);
        let b_is_dir = b.file_type().map(|ft| ft.is_dir()).unwrap_or(false);
        b_is_dir
            .cmp(&a_is_dir)
            .then(a.file_name().cmp(&b.file_name()))
    });

    let count = entries.len();

    for (i, entry) in entries.iter().enumerate() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let is_dir = entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false);
        let is_last = i == count - 1;
        let connector = if is_last { "└── " } else { "├── " };

        let display_name = if is_dir {
            format!("{}/", name)
        } else {
            name.clone()
        };
        out.push_str(&format!("{}{}{}\n", prefix, connector, display_name));

        if is_dir {
            let new_prefix = if is_last {
                format!("{}    ", prefix)
            } else {
                format!("{}│   ", prefix)
            };
            run_tree(&path, &new_prefix, depth + 1, max_depth, out, matcher)?;
        }
    }
    Ok(())
}
