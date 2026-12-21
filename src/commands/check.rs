use crate::cache::{TaskCache, compute_task_fingerprint};
use crate::commands::{audit, doctor, replace, trim};
use crate::config::Config;
use crate::dag::{
    NodeOutcome, build_plan, execute_dag, render_graph_ascii, render_graph_mermaid,
    select_affected_tasks,
};
use crate::git::changed_files_since;
use crate::manifest::{LoadedManifest, TaskDef};
use crate::matcher::FilterMatcher;
use crate::output::{Diagnostic, OutputMode, format_duration};
use crate::parsers::{ParserKind, extract_diagnostics};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskStatus {
    Pass,
    Cached,
    Fail,
    Skipped,
}

#[derive(Debug, Clone, Serialize)]
pub struct TaskResult {
    pub name: String,
    pub status: TaskStatus,
    pub duration_ms: u128,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckReport {
    pub ok: bool,
    pub duration_ms: u128,
    pub tasks: Vec<TaskResult>,
}

pub struct CheckOptions {
    pub tasks: Vec<String>,
    pub since: Option<String>,
    pub graph: bool,
    pub mermaid: bool,
    pub jobs: usize,
    pub no_cache: bool,
    pub fail_fast: bool,
    pub max_errors: usize,
    pub mode: OutputMode,
}

pub fn execute(
    loaded: &LoadedManifest,
    global_cfg: &Config,
    opts: CheckOptions,
) -> Result<CheckReport, String> {
    let start = Instant::now();
    let (target_tasks, since_changed) = if let Some(ref git_ref) = opts.since {
        let changed = changed_files_since(&loaded.root_dir, git_ref)?;
        let affected = select_affected_tasks(&loaded.manifest.tasks, &changed, &opts.tasks)?;
        if affected.is_empty() {
            let report = CheckReport {
                ok: true,
                duration_ms: start.elapsed().as_millis(),
                tasks: Vec::new(),
            };
            match opts.mode {
                OutputMode::Json => {
                    if let Ok(json) = serde_json::to_string_pretty(&report) {
                        println!("{}", json);
                    }
                }
                OutputMode::Ai => {
                    println!(
                        "OK [no tasks affected since {}] ({})",
                        git_ref,
                        format_duration(report.duration_ms)
                    );
                }
                OutputMode::Human => {
                    println!(
                        "No tasks affected by changes since '{}' ({}).",
                        git_ref,
                        format_duration(report.duration_ms)
                    );
                }
            }
            return Ok(report);
        }
        let changed_set: BTreeSet<String> = changed.into_iter().collect();
        (affected, Some(changed_set))
    } else {
        (opts.tasks.clone(), None)
    };

    let plan = build_plan(&loaded.manifest.tasks, &target_tasks)?;

    if opts.graph || opts.mermaid {
        if opts.mermaid {
            print!("{}", render_graph_mermaid(&plan));
        } else {
            print!("{}", render_graph_ascii(&plan));
        }
        return Ok(CheckReport {
            ok: true,
            duration_ms: start.elapsed().as_millis(),
            tasks: Vec::new(),
        });
    }

    if plan.tasks.is_empty() {
        let report = CheckReport {
            ok: true,
            duration_ms: 0,
            tasks: Vec::new(),
        };
        print_check_report(&report, opts.mode, opts.max_errors);
        return Ok(report);
    }

    let merged_cfg = loaded.merged_config(global_cfg);
    let matcher = FilterMatcher::new(&merged_cfg.global.ignore, &[]);
    let cache = Mutex::new(TaskCache::load(&loaded.root_dir));
    let dirty_cache = Mutex::new(false);

    let results_map = execute_dag(&plan, opts.jobs, !opts.fail_fast, |name, def, dep_hashes, skip| {
        if skip {
            return (
                NodeOutcome::Skipped,
                None,
                TaskResult {
                    name: name.to_string(),
                    status: TaskStatus::Skipped,
                    duration_ms: 0,
                    diagnostics: vec![Diagnostic::message_only("Skipped due to upstream failure")],
                },
            );
        }

        let task_start = Instant::now();
        let is_incremental_audit = since_changed.is_some()
            && def
                .builtin
                .as_deref()
                .map(|b| b.trim().eq_ignore_ascii_case("audit"))
                .unwrap_or(false);
        let cacheable = !opts.no_cache && !is_incremental_audit && def.is_cacheable();
        let fingerprint = if !is_incremental_audit && def.is_cacheable() {
            match compute_task_fingerprint(&loaded.root_dir, name, def, dep_hashes, &matcher) {
                Ok(fp) => Some(fp),
                Err(err) => {
                    return (
                        NodeOutcome::Failed,
                        None,
                        TaskResult {
                            name: name.to_string(),
                            status: TaskStatus::Fail,
                            duration_ms: task_start.elapsed().as_millis(),
                            diagnostics: vec![Diagnostic::message_only(err)],
                        },
                    );
                }
            }
        } else {
            None
        };

        if cacheable
            && let Some(ref fp) = fingerprint
            && fp.outputs_present
        {
            let guard = cache.lock().unwrap();
            if guard.is_hit(name, &fp.hash) {
                return (
                    NodeOutcome::Success,
                    Some(fp.hash.clone()),
                    TaskResult {
                        name: name.to_string(),
                        status: TaskStatus::Cached,
                        duration_ms: task_start.elapsed().as_millis(),
                        diagnostics: Vec::new(),
                    },
                );
            }
        }

        let (ok, diagnostics) = run_single_task(
            loaded,
            &merged_cfg,
            &matcher,
            def,
            since_changed.as_ref(),
        );
        let duration_ms = task_start.elapsed().as_millis();

        if ok {
            let hash_out = fingerprint.as_ref().map(|fp| fp.hash.clone());
            if let Some(ref fp) = fingerprint {
                let mut guard = cache.lock().unwrap();
                guard.record(name, fp.hash.clone(), duration_ms, fp.input_count);
                *dirty_cache.lock().unwrap() = true;
            }
            (
                NodeOutcome::Success,
                hash_out,
                TaskResult {
                    name: name.to_string(),
                    status: TaskStatus::Pass,
                    duration_ms,
                    diagnostics,
                },
            )
        } else {
            let outcome = if def.allow_fail.unwrap_or(false) {
                NodeOutcome::Success
            } else {
                NodeOutcome::Failed
            };
            (
                outcome,
                None,
                TaskResult {
                    name: name.to_string(),
                    status: TaskStatus::Fail,
                    duration_ms,
                    diagnostics,
                },
            )
        }
    });

    if *dirty_cache.lock().unwrap() {
        let guard = cache.lock().unwrap();
        let _ = guard.save(&loaded.root_dir);
    }

    let ordered_tasks: Vec<TaskResult> = plan
        .topo_order
        .iter()
        .filter_map(|name| results_map.get(name).cloned())
        .collect();

    let ok = ordered_tasks.iter().all(|r| {
        let allow_fail = plan
            .tasks
            .get(&r.name)
            .and_then(|d| d.allow_fail)
            .unwrap_or(false);
        matches!(r.status, TaskStatus::Pass | TaskStatus::Cached) || allow_fail
    });

    let report = CheckReport {
        ok,
        duration_ms: start.elapsed().as_millis(),
        tasks: ordered_tasks,
    };

    print_check_report(&report, opts.mode, opts.max_errors);
    Ok(report)
}

fn run_single_task(
    loaded: &LoadedManifest,
    merged_cfg: &Config,
    matcher: &FilterMatcher,
    def: &TaskDef,
    since_changed: Option<&BTreeSet<String>>,
) -> (bool, Vec<Diagnostic>) {
    if let Some(ref builtin) = def.builtin {
        return run_builtin_task(
            loaded,
            merged_cfg,
            matcher,
            builtin,
            def.cwd.as_deref(),
            since_changed,
        );
    }

    let Some(ref cmd_str) = def.cmd else {
        return (
            false,
            vec![Diagnostic::message_only(
                "Task must define either 'cmd' or 'builtin'",
            )],
        );
    };

    let workdir = match &def.cwd {
        Some(sub) => loaded.root_dir.join(sub),
        None => loaded.root_dir.clone(),
    };

    let output = run_shell_command(cmd_str, &workdir, &def.env);
    match output {
        Ok((exit_code, combined)) => {
            if exit_code == 0 {
                (true, Vec::new())
            } else {
                let parser = ParserKind::from_str_or_cmd(def.parser.as_deref(), Some(cmd_str));
                let diags = extract_diagnostics(parser, &combined, exit_code);
                (false, diags)
            }
        }
        Err(err) => (false, vec![Diagnostic::message_only(err)]),
    }
}

fn run_builtin_task(
    loaded: &LoadedManifest,
    merged_cfg: &Config,
    matcher: &FilterMatcher,
    builtin: &str,
    cwd: Option<&str>,
    since_changed: Option<&BTreeSet<String>>,
) -> (bool, Vec<Diagnostic>) {
    let target_dir = match cwd {
        Some(sub) => loaded.root_dir.join(sub),
        None => loaded.root_dir.clone(),
    };
    let dir_str = target_dir.to_string_lossy().into_owned();

    match builtin.trim().to_ascii_lowercase().as_str() {
        "purge" => {
            let r1 = replace::execute(
                replace::ReplaceOptions {
                    ext: "*".to_string(),
                    dir: dir_str.clone(),
                    ignore: Vec::new(),
                    ruleset: Some("weird-chars".to_string()),
                    rule: None,
                    find: None,
                    replace: None,
                    use_regex: false,
                    dry_run: false,
                    quiet: true,
                },
                merged_cfg,
            );
            let r2 = trim::execute("*".to_string(), dir_str, Vec::new(), false, true, merged_cfg);
            match (r1, r2) {
                (Ok(_), Ok(_)) => (true, Vec::new()),
                (Err(e), _) | (_, Err(e)) => {
                    (false, vec![Diagnostic::message_only(e.to_string())])
                }
            }
        }
        "trim" => match trim::execute("*".to_string(), dir_str, Vec::new(), false, true, merged_cfg) {
            Ok(_) => (true, Vec::new()),
            Err(e) => (false, vec![Diagnostic::message_only(e.to_string())]),
        },
        "replace" => match replace::execute(
            replace::ReplaceOptions {
                ext: "*".to_string(),
                dir: dir_str,
                ignore: Vec::new(),
                ruleset: Some("weird-chars".to_string()),
                rule: None,
                find: None,
                replace: None,
                use_regex: false,
                dry_run: false,
                quiet: true,
            },
            merged_cfg,
        ) {
            Ok(_) => (true, Vec::new()),
            Err(e) => (false, vec![Diagnostic::message_only(e.to_string())]),
        },
        "audit" => {
            let scoped_changed: Option<BTreeSet<String>> = since_changed.map(|files| match cwd {
                Some(sub) => {
                    let prefix = format!(
                        "{}/",
                        sub.replace('\\', "/")
                            .trim_start_matches("./")
                            .trim_end_matches('/')
                    );
                    files
                        .iter()
                        .filter_map(|f| f.strip_prefix(&prefix).map(String::from))
                        .collect()
                }
                None => files.clone(),
            });
            match audit::run_audit_filtered(
                &target_dir,
                &loaded.manifest.audit,
                matcher,
                scoped_changed.as_ref(),
            ) {
                Ok(report) => (report.ok, report.violations),
                Err(e) => (false, vec![Diagnostic::message_only(e)]),
            }
        }
        "doctor" => {
            let report = doctor::run_doctor(&loaded.manifest.toolchain);
            let diags = report
                .tools
                .into_iter()
                .filter(|t| !t.ok)
                .map(|t| Diagnostic {
                    file: None,
                    line: None,
                    column: None,
                    code: Some(format!("toolchain:{}", t.tool)),
                    message: t
                        .error
                        .unwrap_or_else(|| format!("required {}", t.required)),
                })
                .collect();
            (report.ok, diags)
        }
        other => (
            false,
            vec![Diagnostic::message_only(format!(
                "Unknown builtin task '{}' (expected: purge, trim, replace, audit, doctor)",
                other
            ))],
        ),
    }
}

fn run_shell_command(
    cmd: &str,
    cwd: &Path,
    env: &BTreeMap<String, String>,
) -> Result<(i32, String), String> {
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut c = Command::new("cmd");
        c.args(["/C", cmd]);
        c
    };

    #[cfg(not(target_os = "windows"))]
    let mut command = {
        let mut c = Command::new("sh");
        c.args(["-c", cmd]);
        c
    };

    command.current_dir(cwd);
    for (k, v) in env {
        command.env(k, v);
    }

    let output = command
        .output()
        .map_err(|e| format!("Failed to spawn '{}': {}", cmd, e))?;
    let exit_code = output.status.code().unwrap_or(-1);
    let mut combined = String::from_utf8_lossy(&output.stdout).into_owned();
    if !output.stderr.is_empty() {
        if !combined.ends_with('\n') && !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(&String::from_utf8_lossy(&output.stderr));
    }
    Ok((exit_code, combined))
}

pub fn print_check_report(report: &CheckReport, mode: OutputMode, max_errors: usize) {
    match mode {
        OutputMode::Json => {
            if let Ok(json) = serde_json::to_string_pretty(report) {
                println!("{}", json);
            }
        }
        OutputMode::Ai => {
            if report.tasks.is_empty() {
                println!("OK [no tasks defined]");
                return;
            }
            if report.ok {
                let names: Vec<String> = report
                    .tasks
                    .iter()
                    .map(|t| match t.status {
                        TaskStatus::Cached => format!("{}(cached)", t.name),
                        _ => t.name.clone(),
                    })
                    .collect();
                println!(
                    "OK [{}] ({})",
                    names.join(", "),
                    format_duration(report.duration_ms)
                );
            } else {
                let failed: Vec<&TaskResult> = report
                    .tasks
                    .iter()
                    .filter(|t| t.status == TaskStatus::Fail)
                    .collect();
                let failed_names: Vec<&str> = failed.iter().map(|t| t.name.as_str()).collect();
                println!(
                    "FAIL [{}] ({}/{} failed, {})",
                    failed_names.join(", "),
                    failed.len(),
                    report.tasks.len(),
                    format_duration(report.duration_ms)
                );
                let mut budget = max_errors;
                let mut omitted = 0usize;
                for task in failed {
                    println!("[{}]", task.name);
                    for d in &task.diagnostics {
                        if budget > 0 {
                            println!("  {}", d.format_compact());
                            budget -= 1;
                        } else {
                            omitted += 1;
                        }
                    }
                }
                if omitted > 0 {
                    println!(
                        "... (+{} more errors omitted; re-run with --max-errors {})",
                        omitted,
                        max_errors + omitted
                    );
                }
            }
        }
        OutputMode::Human => {
            if report.tasks.is_empty() {
                println!("No tasks defined in nexenal.toml. Run 'nexenal init' to create one.");
                return;
            }
            println!(
                "Nexenal [Check] {} task(s) ({}):",
                report.tasks.len(),
                format_duration(report.duration_ms)
            );
            for t in &report.tasks {
                let badge = match t.status {
                    TaskStatus::Pass => "PASS  ",
                    TaskStatus::Cached => "CACHED",
                    TaskStatus::Fail => "FAIL  ",
                    TaskStatus::Skipped => "SKIP  ",
                };
                println!(
                    "  [{}] {:<20} ({})",
                    badge,
                    t.name,
                    format_duration(t.duration_ms)
                );
            }

            let failed: Vec<&TaskResult> = report
                .tasks
                .iter()
                .filter(|t| t.status == TaskStatus::Fail && !t.diagnostics.is_empty())
                .collect();
            if !failed.is_empty() {
                println!("\nDiagnostics:");
                let mut budget = max_errors;
                let mut omitted = 0usize;
                for task in failed {
                    println!("  [{}]", task.name);
                    for d in &task.diagnostics {
                        if budget > 0 {
                            println!("    {}", d.format_compact());
                            budget -= 1;
                        } else {
                            omitted += 1;
                        }
                    }
                }
                if omitted > 0 {
                    println!(
                        "  ... (+{} more errors omitted; re-run with --max-errors {})",
                        omitted,
                        max_errors + omitted
                    );
                }
            }
        }
    }
}
