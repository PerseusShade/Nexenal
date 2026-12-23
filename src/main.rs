use clap::{CommandFactory, Parser};
use nexenal::cli::{Cli, Commands, ConfigActions};
use nexenal::commands::check::CheckOptions;
use nexenal::commands::custom::CustomRunOptions;
use nexenal::commands::diff::DiffOptions;
use nexenal::commands::map::MapOptions;
use nexenal::commands::{
    all, audit, check, clean, custom, diff, doctor, exec, hook, init, map, replace, tree, trim,
};
use nexenal::config::{Config, fetch_online_default_config, load_config, save_config};
use nexenal::git::{changed_files_since, staged_files};
use nexenal::manifest::load_project_manifest;
use nexenal::matcher::FilterMatcher;
use nexenal::output::{OutputMode, emit};
use nexenal::updater::{open_file, update_nexenal};
use std::collections::BTreeSet;
use std::env;
use std::path::Path;
use std::process::ExitCode;

const STACK_BYTES: usize = 8 * 1024 * 1024;

fn default_jobs() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
}

fn main() -> ExitCode {
    let outcome = std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(run)
        .map_err(|e| format!("Failed to start: {}", e))
        .and_then(|handle| {
            handle
                .join()
                .unwrap_or_else(|_| Err("Internal error".to_string()))
        });
    match outcome {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(err) => {
            eprintln!("[ERROR] {}", err);
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<bool, String> {
    let args: Vec<String> = env::args().collect();
    let global_cfg = load_config();

    if args.len() > 1 && !args[1].starts_with('-') {
        let first_arg = &args[1];
        let native_commands = [
            "check", "diff", "audit", "map", "doctor", "init", "tree", "all", "replace", "trim",
            "run", "clean", "config", "update", "docs", "license", "help", "exec", "hook",
        ];

        if !native_commands.contains(&first_arg.as_str()) {
            let loaded = load_project_manifest(Path::new("."), None)?;
            let merged_cfg = loaded.merged_config(&global_cfg);

            if merged_cfg.custom_commands.contains_key(first_arg) {
                let is_quiet = args.iter().any(|a| a == "-q" || a == "--quiet");
                let is_dry_run = args.iter().any(|a| a == "--dry-run");
                return custom::execute(
                    first_arg,
                    CustomRunOptions {
                        dir: ".".to_string(),
                        ext: "*".to_string(),
                        ignore: Vec::new(),
                        dry_run: is_dry_run,
                        quiet: is_quiet,
                    },
                    &merged_cfg,
                )
                .map_err(|e| e.to_string());
            }

            if loaded.manifest.tasks.contains_key(first_arg) {
                let ai = args.iter().any(|a| a == "--ai" || a == "--compact");
                let json = args.iter().any(|a| a == "--json");
                let no_cache = args.iter().any(|a| a == "--no-cache");
                let report = check::execute(
                    &loaded,
                    &global_cfg,
                    CheckOptions {
                        tasks: vec![first_arg.clone()],
                        since: None,
                        graph: false,
                        mermaid: false,
                        jobs: default_jobs(),
                        no_cache,
                        fail_fast: false,
                        max_errors: 20,
                        mode: OutputMode::from_flags(ai, json),
                    },
                )?;
                return Ok(report.ok);
            }
        }
    }

    let cli = Cli::parse();

    match cli.command {
        Some(Commands::Check {
            tasks,
            dir,
            manifest,
            since,
            graph,
            mermaid,
            jobs,
            no_cache,
            fail_fast,
            max_errors,
            ai,
            json,
        }) => {
            let loaded =
                load_project_manifest(Path::new(&dir), manifest.as_deref().map(Path::new))?;
            let report = check::execute(
                &loaded,
                &global_cfg,
                CheckOptions {
                    tasks,
                    since,
                    graph,
                    mermaid,
                    jobs: jobs.unwrap_or_else(default_jobs),
                    no_cache,
                    fail_fast,
                    max_errors,
                    mode: OutputMode::from_flags(ai, json),
                },
            )?;
            Ok(report.ok)
        }

        Some(Commands::Diff {
            dir,
            paths,
            staged,
            base,
            stat,
            symbols,
            max_lines,
            budget,
            ignore,
            ai,
            json,
        }) => {
            let loaded = load_project_manifest(Path::new(&dir), None)?;
            let ignores = loaded.merged_ignores(&global_cfg);
            diff::execute(
                DiffOptions {
                    dir,
                    paths,
                    staged,
                    base,
                    stat_only: stat,
                    symbols,
                    max_lines,
                    budget,
                    ignore,
                    mode: OutputMode::from_flags(ai, json),
                },
                &ignores,
            )?;
            Ok(true)
        }

        Some(Commands::Audit {
            dir,
            manifest,
            since,
            staged,
            max_errors,
            ai,
            json,
        }) => {
            let loaded =
                load_project_manifest(Path::new(&dir), manifest.as_deref().map(Path::new))?;
            let ignores = loaded.merged_ignores(&global_cfg);
            let matcher = FilterMatcher::new(&ignores, &[]);
            let only_files: Option<BTreeSet<String>> = if let Some(ref git_ref) = since {
                Some(
                    changed_files_since(&loaded.root_dir, git_ref)?
                        .into_iter()
                        .collect(),
                )
            } else if staged {
                Some(staged_files(&loaded.root_dir)?.into_iter().collect())
            } else {
                None
            };
            let report = audit::run_audit_filtered(
                &loaded.root_dir,
                &loaded.manifest.audit,
                &matcher,
                only_files.as_ref(),
            )?;
            audit::print_audit_report(&report, OutputMode::from_flags(ai, json), max_errors);
            Ok(report.ok)
        }

        Some(Commands::Map {
            dir,
            max_depth,
            max_entries,
            symbols,
            max_symbols,
            budget,
            no_stats,
            output,
            ignore,
            clipboard,
            ai,
            json,
        }) => {
            let loaded = load_project_manifest(Path::new(&dir), None)?;
            let ignores = loaded.merged_ignores(&global_cfg);
            map::execute(
                MapOptions {
                    dir,
                    max_depth,
                    max_entries,
                    symbols,
                    max_symbols,
                    budget,
                    no_stats,
                    output,
                    clipboard,
                    ignore,
                    mode: OutputMode::from_flags(ai, json),
                },
                &ignores,
            )
            .map_err(|e| e.to_string())?;
            Ok(true)
        }

        Some(Commands::Doctor {
            dir,
            manifest,
            ai,
            json,
        }) => {
            let loaded =
                load_project_manifest(Path::new(&dir), manifest.as_deref().map(Path::new))?;
            let report = doctor::run_doctor(&loaded.manifest.toolchain);
            doctor::print_doctor_report(&report, OutputMode::from_flags(ai, json));
            Ok(report.ok)
        }

        Some(Commands::Exec {
            parser,
            max_lines,
            max_errors,
            json,
            command,
        }) => {
            let loaded = load_project_manifest(Path::new("."), None)?;
            let root = loaded.manifest_path.as_ref().map(|_| loaded.root_dir.as_path());
            let code = exec::execute(
                &exec::ExecOptions {
                    command,
                    parser,
                    max_lines,
                    max_errors,
                    mode: OutputMode::from_flags(true, json),
                },
                root,
            )?;
            std::process::exit(code)
        }

        Some(Commands::Hook) => {
            let input = std::io::read_to_string(std::io::stdin()).map_err(|e| e.to_string())?;
            if let Some(answer) = hook::respond(&input)? {
                emit(&answer);
            }
            Ok(true)
        }

        Some(Commands::Init { hooks: true, .. }) => {
            emit(hook::CLAUDE_SETTINGS);
            Ok(true)
        }

        Some(Commands::Init { agents: true, .. }) => {
            emit(init::AGENTS_SNIPPET);
            Ok(true)
        }

        Some(Commands::Init {
            dir,
            extends,
            force,
            quiet,
            ..
        }) => init::execute(&dir, force, extends, quiet).map_err(|e| e.to_string()),

        Some(Commands::Tree {
            dir,
            output,
            ignore,
            max_depth,
            stdout,
            clipboard,
            quiet,
        }) => {
            let loaded = load_project_manifest(Path::new(&dir), None)?;
            let merged_cfg = loaded.merged_config(&global_cfg);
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
                &merged_cfg,
            )
            .map_err(|e| e.to_string())?;
            Ok(true)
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
            let loaded = load_project_manifest(Path::new(&dir), None)?;
            let merged_cfg = loaded.merged_config(&global_cfg);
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
                &merged_cfg,
            )
            .map_err(|e| e.to_string())?;
            Ok(true)
        }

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
            let loaded = load_project_manifest(Path::new(&dir), None)?;
            let merged_cfg = loaded.merged_config(&global_cfg);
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
                &merged_cfg,
            )
            .map_err(|e| e.to_string())?;
            Ok(true)
        }

        Some(Commands::Trim {
            ext,
            dir,
            ignore,
            dry_run,
            quiet,
        }) => {
            let loaded = load_project_manifest(Path::new(&dir), None)?;
            let merged_cfg = loaded.merged_config(&global_cfg);
            trim::execute(ext, dir, ignore, dry_run, quiet, &merged_cfg)
                .map_err(|e| e.to_string())?;
            Ok(true)
        }

        Some(Commands::Run {
            command_name,
            ext,
            dir,
            ignore,
            dry_run,
            quiet,
            ai,
            json,
            no_cache,
        }) => {
            let loaded = load_project_manifest(Path::new(&dir), None)?;
            let merged_cfg = loaded.merged_config(&global_cfg);
            if merged_cfg.custom_commands.contains_key(&command_name) {
                custom::execute(
                    &command_name,
                    CustomRunOptions {
                        dir,
                        ext,
                        ignore,
                        dry_run,
                        quiet,
                    },
                    &merged_cfg,
                )
                .map_err(|e| e.to_string())
            } else if loaded.manifest.tasks.contains_key(&command_name) {
                let report = check::execute(
                    &loaded,
                    &global_cfg,
                    CheckOptions {
                        tasks: vec![command_name],
                        since: None,
                        graph: false,
                        mermaid: false,
                        jobs: default_jobs(),
                        no_cache,
                        fail_fast: false,
                        max_errors: 20,
                        mode: OutputMode::from_flags(ai, json),
                    },
                )?;
                Ok(report.ok)
            } else {
                Err(format!(
                    "Workflow or task '{}' not found in config or nexenal.toml",
                    command_name
                ))
            }
        }

        Some(Commands::Clean { target, dir }) => {
            clean::execute(target, &dir, &global_cfg).map_err(|e| e.to_string())?;
            Ok(true)
        }

        Some(Commands::Config { action }) => {
            handle_config_action(action, &global_cfg)?;
            Ok(true)
        }

        Some(Commands::Update) => {
            update_nexenal().map_err(|e| format!("Update failed: {}", e))?;
            Ok(true)
        }

        Some(Commands::Docs) => {
            open_file("README.md");
            Ok(true)
        }

        Some(Commands::License) => {
            open_file("LICENSE.md");
            Ok(true)
        }

        None => {
            let _ = Cli::command().print_help();
            println!();
            Ok(true)
        }
    }
}

fn handle_config_action(action: ConfigActions, config: &Config) -> Result<(), String> {
    match action {
        ConfigActions::View => {
            let json_output = serde_json::to_string_pretty(config).map_err(|e| e.to_string())?;
            println!("--- Current Nexenal Configuration ---\n{}", json_output);
        }
        ConfigActions::Edit => {
            open_file("config.json");
        }
        ConfigActions::Ignore { folder } => {
            let mut new_config = config.clone();
            if !new_config.global.ignore.contains(&folder) {
                new_config.global.ignore.push(folder.clone());
                save_config(&new_config).map_err(|e| e.to_string())?;
                println!("Success! Added '{}' to global ignore list.", folder);
            } else {
                println!("Info: '{}' is already in the global ignore list.", folder);
            }
        }
        ConfigActions::Unignore { folder } => {
            let mut new_config = config.clone();
            if let Some(pos) = new_config.global.ignore.iter().position(|x| *x == folder) {
                new_config.global.ignore.remove(pos);
                save_config(&new_config).map_err(|e| e.to_string())?;
                println!("Success! Removed '{}' from global ignore list.", folder);
            } else {
                println!("Info: '{}' was not found in the global ignore list.", folder);
            }
        }
        ConfigActions::Reset => {
            let default_cfg = Config::default();
            save_config(&default_cfg).map_err(|e| e.to_string())?;
            println!(
                "[SUCCESS] Configuration reset to embedded default assets/config.json settings."
            );
        }
        ConfigActions::Update => {
            println!("Fetching online default configuration...");
            let online_cfg = fetch_online_default_config().map_err(|e| e.to_string())?;
            save_config(&online_cfg).map_err(|e| e.to_string())?;
            println!("[SUCCESS] Config updated successfully from remote repository!");
        }
    }
    Ok(())
}
