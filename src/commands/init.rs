use crate::manifest::MANIFEST_FILE;
use std::fs;
use std::io;
use std::path::Path;

pub const AGENTS_SNIPPET: &str = "\
## Nexenal

- Orient yourself on an unfamiliar repository with `nexenal map --ai --symbols` (use `--budget <tokens>` on large repos).
- Validate once at the end with `nexenal check --ai`. It replaces separate test, lint and audit runs.
- Run ad-hoc noisy commands (`cargo`, `go`, `tsc`, `eslint`, `vitest`, `pnpm`/`npm`) through `nexenal exec -- <cmd>` when not already hooked.
- Review changes you did not make with `nexenal diff --ai` (or `--symbols` for an overview). Do not print your own edits again.
";

pub fn execute(
    dir: &str,
    force: bool,
    extends: Option<String>,
    quiet: bool,
) -> io::Result<bool> {
    let root = Path::new(dir);
    let target = root.join(MANIFEST_FILE);

    if target.exists() && !force {
        eprintln!(
            "[ERROR] '{}' already exists. Use --force to overwrite.",
            target.display()
        );
        return Ok(false);
    }

    let abs = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let name = abs
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".to_string());

    let has_rust = root.join("Cargo.toml").is_file();
    let has_go = root.join("go.mod").is_file();
    let web_dir = find_node_dir(root);

    let mut content = String::new();
    if let Some(ref ext_path) = extends {
        content.push_str(&format!("extends = \"{}\"\n\n", ext_path));
    }

    content.push_str(&format!("[project]\nname = \"{}\"\n\n", name));

    content.push_str("[toolchain]\n");
    if has_rust {
        content.push_str("rustc = \">=1.80\"\ncargo = \">=1.80\"\n");
    }
    if has_go {
        content.push_str("go = \">=1.22\"\n");
    }
    if let Some((_, uses_pnpm)) = &web_dir {
        content.push_str("node = \">=20.0\"\n");
        if *uses_pnpm {
            content.push_str("pnpm = \">=9.0\"\n");
        }
    }
    content.push('\n');

    content.push_str("[tasks.purge]\nbuiltin = \"purge\"\ndescription = \"Clean typographic characters and trailing whitespace\"\n\n");
    content.push_str("[tasks.audit]\nbuiltin = \"audit\"\ndepends_on = [\"purge\"]\ndescription = \"Run static compliance rules\"\n\n");

    if has_rust {
        content.push_str(
            "[tasks.test-rust]\ncmd = \"cargo test\"\ninputs = [\"Cargo.toml\", \"src/**\", \"crates/**\", \"tests/**\"]\ndepends_on = [\"audit\"]\nparser = \"cargo\"\n\n",
        );
    }
    if has_go {
        content.push_str(
            "[tasks.test-go]\ncmd = \"go test ./...\"\ninputs = [\"go.mod\", \"cmd/**\", \"internal/**\"]\ndepends_on = [\"audit\"]\nparser = \"go\"\n\n",
        );
    }
    if let Some((subdir, uses_pnpm)) = &web_dir {
        let pm = if *uses_pnpm { "pnpm" } else { "npm" };
        let cwd_line = if subdir == "." {
            String::new()
        } else {
            format!("cwd = \"{}\"\n", subdir)
        };
        let prefix = if subdir == "." {
            String::new()
        } else {
            format!("{}/", subdir)
        };
        content.push_str(&format!(
            "[tasks.build-web]\n{}cmd = \"{} run build\"\ninputs = [\"{}src/**\", \"{}public/**\", \"{}package.json\", \"{}index.html\"]\ndepends_on = [\"audit\"]\nparser = \"vite\"\n\n",
            cwd_line, pm, prefix, prefix, prefix, prefix
        ));
    }

    if extends.is_none() {
        content.push_str("[audit.no_comments]\nenabled = false\nallow_prefixes = [\"//go:\", \"#!\"]\n");
    }

    fs::write(&target, content)?;
    if !quiet {
        println!("[SUCCESS] Generated '{}' for '{}'.", target.display(), name);
    }

    Ok(true)
}

fn find_node_dir(root: &Path) -> Option<(String, bool)> {
    for candidate in [".", "web", "frontend", "ui", "ui-server"] {
        let dir = if candidate == "." {
            root.to_path_buf()
        } else {
            root.join(candidate)
        };
        if dir.join("package.json").is_file() {
            let uses_pnpm = dir.join("pnpm-lock.yaml").is_file()
                || root.join("pnpm-lock.yaml").is_file();
            return Some((candidate.to_string(), uses_pnpm));
        }
    }
    None
}
