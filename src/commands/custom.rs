use crate::cli::{Cli, Commands};
use crate::commands::{all, clean, replace, tree, trim};
use crate::config::Config;
use clap::Parser;
use std::io;

pub struct CustomRunOptions {
    pub dir: String,
    pub ext: String,
    pub ignore: Vec<String>,
    pub dry_run: bool,
    pub quiet: bool,
}

pub fn execute(
    command_name: &str,
    opts: CustomRunOptions,
    config: &Config,
) -> io::Result<bool> {
    let custom_cmd = match config.custom_commands.get(command_name) {
        Some(cmd) => cmd,
        None => {
            eprintln!(
                "[ERROR] Custom workflow '{}' not found in configuration.",
                command_name
            );
            if !config.custom_commands.is_empty() {
                println!("\nAvailable custom workflows:");
                for (name, cmd) in &config.custom_commands {
                    println!("  - {}: {}", name, cmd.description);
                }
            }
            return Ok(false);
        }
    };

    for step_str in &custom_cmd.steps {
        let mut tokens = vec!["nexenal".to_string()];
        tokens.extend(step_str.split_whitespace().map(|s| s.to_string()));

        if opts.dry_run && !tokens.iter().any(|t| t == "--dry-run") {
            tokens.push("--dry-run".to_string());
        }
        if opts.quiet && !tokens.iter().any(|t| t == "-q" || t == "--quiet") {
            tokens.push("-q".to_string());
        }
        if opts.dir != "." && !tokens.iter().any(|t| t == "-d" || t == "--dir") {
            tokens.push("--dir".to_string());
            tokens.push(opts.dir.clone());
        }
        if opts.ext != "*"
            && !tokens.iter().any(|t| t == "-e" || t == "--ext")
            && matches!(tokens.get(1).map(String::as_str), Some("replace" | "trim"))
        {
            tokens.push("--ext".to_string());
            tokens.push(opts.ext.clone());
        }
        for ig in &opts.ignore {
            tokens.push("--ignore".to_string());
            tokens.push(ig.clone());
        }

        match Cli::try_parse_from(&tokens) {
            Ok(cli) => match cli.command {
                Some(Commands::Replace {
                    ext,
                    dir,
                    ignore,
                    ruleset,
                    rule,
                    find,
                    replace: repl,
                    regex,
                    dry_run,
                    quiet,
                }) => {
                    replace::execute(
                        replace::ReplaceOptions {
                            ext,
                            dir,
                            ignore,
                            ruleset,
                            rule,
                            find,
                            replace: repl,
                            use_regex: regex,
                            dry_run,
                            quiet,
                        },
                        config,
                    )?;
                }
                Some(Commands::Trim {
                    ext,
                    dir,
                    ignore,
                    dry_run,
                    quiet,
                }) => {
                    trim::execute(ext, dir, ignore, dry_run, quiet, config)?;
                }
                Some(Commands::Tree {
                    dir,
                    output,
                    ignore,
                    max_depth,
                    stdout,
                    clipboard,
                    quiet,
                }) => {
                    tree::execute(
                        tree::TreeOptions {
                            dir,
                            output,
                            ignore,
                            max_depth,
                            stdout,
                            clipboard,
                            quiet,
                        },
                        config,
                    )?;
                }
                Some(Commands::All {
                    ext,
                    dir,
                    output,
                    ignore,
                    stdout,
                    clipboard,
                    quiet,
                }) => {
                    all::execute(
                        all::AllOptions {
                            ext,
                            dir,
                            output,
                            ignore,
                            stdout,
                            clipboard,
                            quiet,
                        },
                        config,
                    )?;
                }
                Some(Commands::Clean { target, dir }) => {
                    clean::execute(target, &dir, config)?;
                }
                _ => {
                    eprintln!("[WARN] Unsupported step in custom workflow: '{}'", step_str);
                }
            },
            Err(e) => {
                eprintln!("[ERROR] Invalid step syntax '{}': {}", step_str, e);
                return Ok(false);
            }
        }
    }

    Ok(true)
}
