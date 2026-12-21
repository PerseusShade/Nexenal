use crate::config::Config;
use crate::matcher::{FilterMatcher, WalkEntry, collect_entries};
use crate::output::clean_windows_verbatim;
use crate::updater::copy_to_clipboard;
use std::collections::BTreeMap;
use std::fs::File;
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

    let entries = collect_entries(root, &matcher, true, opts.max_depth);
    let children = index_children(&entries);
    render_tree("", "", 0, opts.max_depth, &children, &mut tree_content);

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

fn index_children(entries: &[WalkEntry]) -> BTreeMap<String, (Vec<String>, Vec<String>)> {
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

fn render_tree(
    parent_rel: &str,
    prefix: &str,
    depth: usize,
    max_depth: Option<usize>,
    children: &BTreeMap<String, (Vec<String>, Vec<String>)>,
    out: &mut String,
) {
    if let Some(limit) = max_depth
        && depth >= limit
    {
        return;
    }

    let Some((dirs, files)) = children.get(parent_rel) else {
        return;
    };

    let count = dirs.len() + files.len();
    let mut row_idx = 0usize;

    for name in dirs {
        row_idx += 1;
        let is_last = row_idx == count;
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
        render_tree(&next_rel, &next_prefix, depth + 1, max_depth, children, out);
    }

    for name in files {
        row_idx += 1;
        let is_last = row_idx == count;
        let connector = if is_last { "└── " } else { "├── " };
        out.push_str(&format!("{}{}{}\n", prefix, connector, name));
    }
}
