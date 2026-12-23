use nexenal::cache::TaskCache;
use nexenal::commands::audit::{run_audit, scan_comments_in_source};
use nexenal::commands::check::{self, CheckOptions, TaskStatus};
use nexenal::commands::diff::{DiffOptions, build_diff_report, compact_unified_diff};
use nexenal::commands::doctor::{SemVer, extract_semver, satisfies_constraint};
use nexenal::commands::init;
use nexenal::commands::map::{build_map, build_map_with_options};
use nexenal::commands::{replace, trim};
use nexenal::config::Config;
use nexenal::dag::{
    NodeOutcome, build_plan, execute_dag, render_graph_ascii, render_graph_mermaid,
    select_affected_tasks,
};
use nexenal::manifest::{
    AuditConfig, ForbidRule, IndentRule, JsonParityRule, MaxLinesRule, NoCommentsConfig, TaskDef,
    load_project_manifest,
};
use nexenal::matcher::{FilterMatcher, collect_files, expand_globs_with_gitignore};
use nexenal::output::{OutputMode, strip_ansi};
use nexenal::parsers::{ParserKind, extract_diagnostics, strip_turbo_prefix};
use std::collections::BTreeMap;
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use tempfile::TempDir;

#[test]
fn manifest_extends_merges_and_overrides() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    fs::write(
        root.join("base.toml"),
        r#"
ignore = ["vendor/"]

[toolchain]
rustc = ">=1.80"
node = ">=20.0"

[audit.no_comments]
enabled = true
allow_prefixes = ["//go:"]

[[audit.forbid]]
id = "no-todo"
pattern = "TODO"
include = ["**/*.rs"]
message = "Base TODO message"

[tasks.lint]
cmd = "echo base"
"#,
    )
    .unwrap();

    fs::write(
        root.join("nexenal.toml"),
        r#"
extends = "base.toml"
ignore = ["generated/"]

[project]
name = "demo"

[toolchain]
node = ">=22.0"

[[audit.forbid]]
id = "no-todo"
pattern = "FIXME"
include = ["**/*.rs"]
message = "Overridden rule"

[tasks.test]
cmd = "echo test"
depends_on = ["lint"]
"#,
    )
    .unwrap();

    let loaded = load_project_manifest(root, None).unwrap();
    assert_eq!(loaded.manifest.project.name.as_deref(), Some("demo"));
    assert!(loaded.manifest.ignore.contains(&"vendor/".to_string()));
    assert!(loaded.manifest.ignore.contains(&"generated/".to_string()));
    assert_eq!(
        loaded.manifest.toolchain.get("rustc").map(String::as_str),
        Some(">=1.80")
    );
    assert_eq!(
        loaded.manifest.toolchain.get("node").map(String::as_str),
        Some(">=22.0")
    );
    assert!(loaded.manifest.audit.no_comments.as_ref().unwrap().enabled);
    assert_eq!(loaded.manifest.audit.forbid.len(), 1);
    assert_eq!(loaded.manifest.audit.forbid[0].pattern, "FIXME");
    assert!(loaded.manifest.tasks.contains_key("lint"));
    assert!(loaded.manifest.tasks.contains_key("test"));
}

#[test]
fn manifest_extends_detects_cycles() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    fs::write(root.join("a.toml"), "extends = \"b.toml\"\n").unwrap();
    fs::write(root.join("b.toml"), "extends = \"a.toml\"\n").unwrap();

    let err = load_project_manifest(root, Some(&root.join("a.toml"))).unwrap_err();
    assert!(
        err.contains("Circular manifest extends"),
        "unexpected error: {}",
        err
    );

    fs::write(
        root.join("typo.toml"),
        "[tasks.a]\ndepend_on = [\"b\"]\n",
    )
    .unwrap();
    let typo_err = load_project_manifest(root, Some(&root.join("typo.toml"))).unwrap_err();
    assert!(typo_err.contains("unknown field"), "got: {}", typo_err);
}

#[test]
fn dag_topological_order_and_cycle_detection() {
    let mut tasks = BTreeMap::new();
    tasks.insert("a".into(), TaskDef::default());
    tasks.insert(
        "b".into(),
        TaskDef {
            depends_on: vec!["a".into()],
            ..Default::default()
        },
    );
    tasks.insert(
        "c".into(),
        TaskDef {
            depends_on: vec!["a".into()],
            ..Default::default()
        },
    );
    tasks.insert(
        "d".into(),
        TaskDef {
            depends_on: vec!["b".into(), "c".into()],
            ..Default::default()
        },
    );

    let plan = build_plan(&tasks, &[]).unwrap();
    let pos = |k: &str| plan.topo_order.iter().position(|x| x == k).unwrap();
    assert!(pos("a") < pos("b"));
    assert!(pos("a") < pos("c"));
    assert!(pos("b") < pos("d"));
    assert!(pos("c") < pos("d"));

    let mut cyclic = BTreeMap::new();
    cyclic.insert(
        "x".into(),
        TaskDef {
            depends_on: vec!["y".into()],
            ..Default::default()
        },
    );
    cyclic.insert(
        "y".into(),
        TaskDef {
            depends_on: vec!["x".into()],
            ..Default::default()
        },
    );
    let err = build_plan(&cyclic, &[]).unwrap_err();
    assert!(err.contains("Circular task dependency"), "got: {}", err);
}

#[test]
fn dag_skips_dependents_on_failure_but_runs_independent_branches() {
    let mut tasks = BTreeMap::new();
    tasks.insert("fail_root".into(), TaskDef::default());
    tasks.insert(
        "child".into(),
        TaskDef {
            depends_on: vec!["fail_root".into()],
            ..Default::default()
        },
    );
    tasks.insert("independent".into(), TaskDef::default());

    let plan = build_plan(&tasks, &[]).unwrap();
    let ran = AtomicUsize::new(0);

    let results = execute_dag(&plan, 2, true, |name, _, _, skip| {
        if skip {
            return (NodeOutcome::Skipped, None, "skipped");
        }
        ran.fetch_add(1, Ordering::SeqCst);
        if name == "fail_root" {
            (NodeOutcome::Failed, None, "failed")
        } else {
            (NodeOutcome::Success, Some("h".into()), "ok")
        }
    });

    assert_eq!(results.get("fail_root"), Some(&"failed"));
    assert_eq!(results.get("child"), Some(&"skipped"));
    assert_eq!(results.get("independent"), Some(&"ok"));
    assert_eq!(ran.load(Ordering::SeqCst), 2);
}

#[test]
fn blake3_cache_hits_and_invalidates_on_input_or_output_change() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/input.txt"), "v1\n").unwrap();

    let cmd = "echo built > out.txt";

    fs::write(
        root.join("nexenal.toml"),
        format!(
            r#"
[tasks.build]
cmd = '{}'
inputs = ["src/**"]
outputs = ["out.txt"]
"#,
            cmd
        ),
    )
    .unwrap();

    let loaded = load_project_manifest(root, None).unwrap();
    let cfg = Config::default();

    let r1 = check::execute(
        &loaded,
        &cfg,
        CheckOptions {
            tasks: vec![],
            since: None,
            graph: false,
            mermaid: false,
            jobs: 2,
            no_cache: false,
            fail_fast: false,
            max_errors: 20,
            mode: OutputMode::Ai,
        },
    )
    .unwrap();
    assert!(r1.ok);
    assert_eq!(r1.tasks[0].status, TaskStatus::Pass);
    assert!(TaskCache::cache_path(root).is_file());

    let r2 = check::execute(
        &loaded,
        &cfg,
        CheckOptions {
            tasks: vec![],
            since: None,
            graph: false,
            mermaid: false,
            jobs: 2,
            no_cache: false,
            fail_fast: false,
            max_errors: 20,
            mode: OutputMode::Ai,
        },
    )
    .unwrap();
    assert!(r2.ok);
    assert_eq!(r2.tasks[0].status, TaskStatus::Cached);

    fs::remove_file(root.join("out.txt")).unwrap();
    let r3 = check::execute(
        &loaded,
        &cfg,
        CheckOptions {
            tasks: vec![],
            since: None,
            graph: false,
            mermaid: false,
            jobs: 2,
            no_cache: false,
            fail_fast: false,
            max_errors: 20,
            mode: OutputMode::Ai,
        },
    )
    .unwrap();
    assert!(r3.ok);
    assert_eq!(r3.tasks[0].status, TaskStatus::Pass);

    fs::write(root.join("src/input.txt"), "v2\n").unwrap();
    let r4 = check::execute(
        &loaded,
        &cfg,
        CheckOptions {
            tasks: vec![],
            since: None,
            graph: false,
            mermaid: false,
            jobs: 2,
            no_cache: false,
            fail_fast: false,
            max_errors: 20,
            mode: OutputMode::Ai,
        },
    )
    .unwrap();
    assert!(r4.ok);
    assert_eq!(r4.tasks[0].status, TaskStatus::Pass);
}

#[test]
fn comment_lexer_avoids_false_positives_and_catches_real_comments() {
    let rust_clean = r##"
fn demo<'a>(x: &'a str) -> &'a str {
    let url = "https://example.com//path";
    let raw = r#"// not a comment /* neither */"#;
    let ch = '/';
    let _ = (url, raw, ch);
    x
}
"##;
    assert!(scan_comments_in_source("src/a.rs", "rs", rust_clean, &[]).is_empty());

    let rust_dirty = "fn a() {\n    // bad comment\n    let x = 1; /* block */\n}\n";
    let diags = scan_comments_in_source("src/b.rs", "rs", rust_dirty, &[]);
    assert_eq!(diags.len(), 2);
    assert_eq!(diags[0].line, Some(2));
    assert_eq!(diags[1].line, Some(3));

    let go_directive = "//go:embed dist/*\npackage web\n// normal comment\n";
    let go_diags = scan_comments_in_source(
        "web.go",
        "go",
        go_directive,
        &["//go:".to_string()],
    );
    assert_eq!(go_diags.len(), 1);
    assert_eq!(go_diags[0].line, Some(3));

    let ts_regex = "const re = /https?:\\/\\//;\nconst s = `http://x`;\n";
    assert!(scan_comments_in_source("a.ts", "ts", ts_regex, &[]).is_empty());

    let html_src = "<!DOCTYPE html>\n<div>ok</div>\n<!-- hidden -->\n";
    let html_diags = scan_comments_in_source("index.html", "html", html_src, &[]);
    assert_eq!(html_diags.len(), 1);
    assert_eq!(html_diags[0].line, Some(3));

    let py_src = "#!/usr/bin/env python3\nx = '# not comment'\n# real comment\n";
    let py_diags = scan_comments_in_source("tool.py", "py", py_src, &[]);
    assert_eq!(py_diags.len(), 1);
    assert_eq!(py_diags[0].line, Some(3));

    let sql_src = "SELECT '-- ok' FROM t;\n-- real sql comment\n";
    let sql_diags = scan_comments_in_source("q.sql", "sql", sql_src, &[]);
    assert_eq!(sql_diags.len(), 1);
    assert_eq!(sql_diags[0].line, Some(2));
}

#[test]
fn audit_forbid_json_parity_indent_require_and_max_lines() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    fs::create_dir_all(root.join("src/locales")).unwrap();
    fs::write(
        root.join("src/App.tsx"),
        "export function App() {\n    return <select><option>A</option></select>;\n}\n",
    )
    .unwrap();
    fs::write(
        root.join("src/BadIndent.ts"),
        "export function x() {\n  return 1;\n\treturn 2;\n}\n",
    )
    .unwrap();
    fs::write(
        root.join("src/locales/en.json"),
        r#"{"nav": {"home": "Home", "settings": "Settings"}}"#,
    )
    .unwrap();
    fs::write(
        root.join("src/locales/fr.json"),
        r#"{"nav": {"home": ""}}"#,
    )
    .unwrap();

    let cfg = AuditConfig {
        no_comments: Some(NoCommentsConfig {
            enabled: true,
            include: vec!["src/**/*.ts".into(), "src/**/*.tsx".into()],
            exclude: vec![],
            allow_prefixes: vec![],
        }),
        forbid: vec![ForbidRule {
            id: "no-native-select".into(),
            pattern: "<select\\b".into(),
            regex: true,
            case_insensitive: false,
            include: vec!["src/**/*.tsx".into()],
            exclude: vec![],
            message: Some("Use CustomSelect".into()),
        }],
        json_parity: vec![JsonParityRule {
            id: "i18n".into(),
            files: vec!["src/locales/*.json".into()],
            no_empty: true,
        }],
        indent: vec![IndentRule {
            id: Some("ts-4-spaces".into()),
            include: vec!["src/**/*.ts".into()],
            exclude: vec![],
            style: "spaces".into(),
            size: Some(4),
        }],
        require_files: vec!["README.md".into()],
        max_file_lines: vec![MaxLinesRule {
            id: Some("tiny".into()),
            max: 2,
            include: vec!["src/App.tsx".into()],
            exclude: vec![],
        }],
    };

    let matcher = FilterMatcher::new(&[], &[]);
    let report = run_audit(root, &cfg, &matcher).unwrap();
    assert!(!report.ok);

    let codes: Vec<&str> = report
        .violations
        .iter()
        .filter_map(|v| v.code.as_deref())
        .collect();
    assert!(codes.contains(&"no-native-select"));
    assert!(codes.contains(&"i18n"));
    assert!(codes.contains(&"ts-4-spaces"));
    assert!(codes.contains(&"require-file"));
    assert!(codes.contains(&"tiny"));
}

#[test]
fn diagnostic_parsers_extract_compact_errors_without_noise() {
    let tsc_raw = "\x1b[31msrc/App.tsx(42,10): error TS2339: Property 'foo' does not exist.\x1b[0m\nFound 1 error.\n";
    let tsc_diags = extract_diagnostics(ParserKind::Tsc, tsc_raw, 2);
    assert_eq!(tsc_diags.len(), 1);
    assert_eq!(tsc_diags[0].file.as_deref(), Some("src/App.tsx"));
    assert_eq!(tsc_diags[0].line, Some(42));
    assert_eq!(tsc_diags[0].code.as_deref(), Some("TS2339"));

    let cargo_raw = "   Compiling demo v0.1.0\nerror[E0425]: cannot find value `x` in this scope\n --> src/main.rs:10:5\nerror: aborting due to 1 previous error\n";
    let cargo_diags = extract_diagnostics(ParserKind::Cargo, cargo_raw, 101);
    assert_eq!(cargo_diags.len(), 1);
    assert_eq!(cargo_diags[0].file.as_deref(), Some("src/main.rs"));
    assert_eq!(cargo_diags[0].line, Some(10));
    assert_eq!(cargo_diags[0].code.as_deref(), Some("E0425"));

    let go_raw = "ok\tpkg/good\t0.01s\ninternal/api/server.go:88:12: undefined: foo\n--- FAIL: TestServer (0.02s)\n";
    let go_diags = extract_diagnostics(ParserKind::Go, go_raw, 1);
    assert_eq!(go_diags.len(), 2);
    assert_eq!(go_diags[0].file.as_deref(), Some("internal/api/server.go"));

    assert_eq!(strip_ansi("\x1b[32mOK\x1b[0m"), "OK");
}

#[test]
fn doctor_semver_parsing_and_constraints() {
    assert_eq!(
        extract_semver("rustc 1.86.0 (05f9846f8 2025-03-31)"),
        Some(SemVer {
            major: 1,
            minor: 86,
            patch: 0
        })
    );
    assert_eq!(
        extract_semver("go version go1.24.1 windows/amd64"),
        Some(SemVer {
            major: 1,
            minor: 24,
            patch: 1
        })
    );

    let v = SemVer {
        major: 1,
        minor: 24,
        patch: 1,
    };
    assert!(satisfies_constraint(v, ">=1.23").unwrap());
    assert!(!satisfies_constraint(v, ">=1.25").unwrap());
    assert!(satisfies_constraint(v, "^1.20").unwrap());
    assert!(!satisfies_constraint(v, "^2.0").unwrap());
    assert!(satisfies_constraint(v, "~1.24.0").unwrap());
    assert!(!satisfies_constraint(v, "~1.23.0").unwrap());
    assert!(satisfies_constraint(v, ">=1.20, <2.0").unwrap());
}

#[test]
fn map_detects_stacks_collapses_dense_dirs_and_extracts_symbols() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    fs::write(root.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("src/lib.rs"),
        "pub fn alpha() {}\npub struct Engine {}\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("icons")).unwrap();
    for i in 0..8 {
        fs::write(root.join(format!("icons/i{}.txt", i)), "x\n").unwrap();
    }

    let matcher = FilterMatcher::new(&[], &[]);
    let summary = build_map(root, &matcher, 4, 3, true).unwrap();
    assert!(summary.stacks.contains(&"rust".to_string()));
    assert!(summary.tree.contains("... (+5 files:"));
    let names: Vec<(&str, usize)> = summary.symbols["src/lib.rs"]
        .iter()
        .map(|s| (s.name.as_str(), s.start))
        .collect();
    assert_eq!(names, vec![("alpha", 1), ("Engine", 2)]);
}

#[test]
fn replace_regex_trim_crlf_and_init_manifest() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    fs::write(root.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();
    fs::write(root.join("sample.txt"), "hello 123   \r\nworld 456\r\n").unwrap();

    let cfg = Config::default();
    replace::execute(
        replace::ReplaceOptions {
            ext: "txt".into(),
            dir: root.to_string_lossy().into_owned(),
            ignore: vec![],
            ruleset: None,
            rule: None,
            find: Some(r"(\d+)".into()),
            replace: Some("[$1]".into()),
            use_regex: true,
            dry_run: false,
            quiet: true,
        },
        &cfg,
    )
    .unwrap();

    trim::execute(
        "txt".into(),
        root.to_string_lossy().into_owned(),
        vec![],
        false,
        true,
        &cfg,
    )
    .unwrap();

    let final_txt = fs::read_to_string(root.join("sample.txt")).unwrap();
    assert_eq!(final_txt, "hello [123]\nworld [456]\n");

    assert!(init::execute(&root.to_string_lossy(), false, None, true).unwrap());
    let loaded = load_project_manifest(root, None).unwrap();
    assert!(loaded.manifest.tasks.contains_key("test-rust"));
}

#[test]
fn cli_binary_end_to_end_exit_codes_and_ai_mode() {
    let bin = env!("CARGO_BIN_EXE_nexenal");
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/ok.rs"), "pub fn ok() {}\n").unwrap();
    fs::write(
        root.join("nexenal.toml"),
        r#"
[project]
name = "e2e"

[audit.no_comments]
enabled = true
include = ["src/**/*.rs"]

[tasks.audit]
builtin = "audit"
inputs = ["src/**/*.rs", "nexenal.toml"]
"#,
    )
    .unwrap();

    let out1 = std::process::Command::new(bin)
        .args(["check", "--ai", "--dir", &root.to_string_lossy()])
        .output()
        .unwrap();
    assert!(out1.status.success());
    let stdout1 = String::from_utf8_lossy(&out1.stdout);
    assert!(stdout1.trim().starts_with("OK [audit]"), "got: {}", stdout1);

    let out2 = std::process::Command::new(bin)
        .args(["check", "--ai", "--dir", &root.to_string_lossy()])
        .output()
        .unwrap();
    assert!(out2.status.success());
    let stdout2 = String::from_utf8_lossy(&out2.stdout);
    assert!(
        stdout2.trim().starts_with("OK [audit(cached)]"),
        "got: {}",
        stdout2
    );

    fs::write(root.join("src/ok.rs"), "// comment\npub fn ok() {}\n").unwrap();
    let out3 = std::process::Command::new(bin)
        .args(["check", "--ai", "--dir", &root.to_string_lossy()])
        .output()
        .unwrap();
    assert!(!out3.status.success());
    let stdout3 = String::from_utf8_lossy(&out3.stdout);
    assert!(stdout3.contains("FAIL [audit]"), "got: {}", stdout3);
    assert!(stdout3.contains("src/ok.rs:1"), "got: {}", stdout3);

    let map_out = std::process::Command::new(bin)
        .args(["map", "--ai", "--symbols", "--dir", &root.to_string_lossy()])
        .output()
        .unwrap();
    assert!(map_out.status.success());
    let map_str = String::from_utf8_lossy(&map_out.stdout);
    assert!(map_str.contains("SYMBOLS:") && map_str.contains("ok"), "got: {}", map_str);

    let graph_out = std::process::Command::new(bin)
        .args(["check", "--graph", "--dir", &root.to_string_lossy()])
        .output()
        .unwrap();
    assert!(graph_out.status.success());
    let graph_str = String::from_utf8_lossy(&graph_out.stdout);
    assert!(graph_str.contains("DAG (1 task(s)"), "got: {}", graph_str);
}

#[test]
fn dag_affected_selection_and_graph_renderers() {
    let mut tasks = BTreeMap::new();
    tasks.insert(
        "purge".into(),
        TaskDef {
            builtin: Some("purge".into()),
            ..Default::default()
        },
    );
    tasks.insert(
        "build-web".into(),
        TaskDef {
            cmd: Some("echo web".into()),
            inputs: vec!["web/src/**".into()],
            depends_on: vec!["purge".into()],
            ..Default::default()
        },
    );
    tasks.insert(
        "test-go".into(),
        TaskDef {
            cmd: Some("echo go".into()),
            inputs: vec!["internal/**".into()],
            depends_on: vec!["purge".into()],
            ..Default::default()
        },
    );
    tasks.insert(
        "package".into(),
        TaskDef {
            cmd: Some("echo pkg".into()),
            depends_on: vec!["build-web".into()],
            ..Default::default()
        },
    );

    let web_only = select_affected_tasks(&tasks, &["web/src/App.tsx".into()], &[]).unwrap();
    assert!(web_only.contains(&"build-web".to_string()));
    assert!(web_only.contains(&"package".to_string()));
    assert!(!web_only.contains(&"test-go".to_string()));

    let none = select_affected_tasks(&tasks, &["README.md".into()], &[]).unwrap();
    assert!(none.is_empty());

    let manifest_hit = select_affected_tasks(&tasks, &["nexenal.toml".into()], &[]).unwrap();
    assert_eq!(manifest_hit.len(), 4);

    let plan = build_plan(&tasks, &[]).unwrap();
    let ascii = render_graph_ascii(&plan);
    assert!(ascii.contains("Stage 0:") && ascii.contains("build-web [cached] <- [purge]"));
    let mermaid = render_graph_mermaid(&plan);
    assert!(mermaid.contains("flowchart LR") && mermaid.contains("purge --> build_web"));
}

fn diff_options(root: &std::path::Path) -> DiffOptions {
    DiffOptions {
        dir: root.to_string_lossy().into_owned(),
        paths: Vec::new(),
        staged: false,
        base: None,
        stat_only: false,
        symbols: false,
        max_lines: Some(120),
        budget: None,
        ignore: Vec::new(),
        mode: OutputMode::Ai,
    }
}

#[test]
fn git_diff_filters_ignored_files_and_since_runs_only_affected() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };

    git(&["init", "-q"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "user.name", "Test"]);

    fs::create_dir_all(root.join("web/src")).unwrap();
    fs::create_dir_all(root.join("backend")).unwrap();
    fs::write(root.join("web/src/app.ts"), "export const v = 1;\n").unwrap();
    fs::write(root.join("backend/main.go"), "package main\n").unwrap();
    fs::write(root.join("pnpm-lock.yaml"), "lockfileVersion: 9\n").unwrap();
    fs::write(
        root.join("nexenal.toml"),
        r#"
[tasks.web]
cmd = "echo web"
inputs = ["web/**"]

[tasks.backend]
cmd = "echo backend"
inputs = ["backend/**"]
"#,
    )
    .unwrap();

    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "init"]);

    fs::write(root.join("web/src/app.ts"), "export const v = 2;\n").unwrap();
    fs::write(root.join("pnpm-lock.yaml"), "lockfileVersion: 9\nchanged: true\n").unwrap();

    let cfg = Config::default();
    let matcher = FilterMatcher::new(&cfg.global.ignore, &[]);
    let diff_report =
        build_diff_report(&diff_options(root), &matcher).unwrap();
    assert!(!diff_report.clean);
    assert_eq!(diff_report.files_changed, 1);
    assert_eq!(diff_report.files_ignored, 1);
    assert_eq!(diff_report.files[0].path, "web/src/app.ts");
    let patch = diff_report.patch.unwrap();
    assert!(patch.contains("--- web/src/app.ts"));
    assert!(patch.contains("+export const v = 2;"));
    assert!(!patch.contains("pnpm-lock.yaml"));

    let bin = env!("CARGO_BIN_EXE_nexenal");
    let since_out = std::process::Command::new(bin)
        .args(["check", "--since", "HEAD", "--ai", "--dir", &root.to_string_lossy()])
        .output()
        .unwrap();
    assert!(since_out.status.success());
    let since_str = String::from_utf8_lossy(&since_out.stdout);
    assert!(since_str.contains("OK [web]"), "got: {}", since_str);
    assert!(!since_str.contains("backend"), "got: {}", since_str);

    let sample_patch = "diff --git a/src/a.rs b/src/a.rs\nindex 123..456 100644\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1 +1 @@\n-old\n+new\n";
    let compact = compact_unified_diff(sample_patch);
    assert_eq!(compact, "--- src/a.rs\n@@ -1 +1 @@\n-old\n+new\n");
}

#[test]
fn matcher_respects_gitignore_nested_and_keeps_hidden_files() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    fs::write(root.join(".gitignore"), "custom_ignored/\n*.gen.ts\ndist/\n").unwrap();
    fs::create_dir_all(root.join("custom_ignored")).unwrap();
    fs::write(root.join("custom_ignored/secret.ts"), "export const x = 1;\n").unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/keep.ts"), "export const ok = true;\n").unwrap();
    fs::write(root.join("src/auto.gen.ts"), "export const gen = 1;\n").unwrap();

    fs::create_dir_all(root.join("packages/web/local-cache")).unwrap();
    fs::write(root.join("packages/web/.gitignore"), "local-cache/\n").unwrap();
    fs::write(root.join("packages/web/local-cache/tmp.ts"), "x\n").unwrap();
    fs::write(root.join("packages/web/index.ts"), "export const w = 1;\n").unwrap();

    fs::create_dir_all(root.join(".github/workflows")).unwrap();
    fs::write(root.join(".github/workflows/ci.yml"), "name: CI\n").unwrap();

    fs::create_dir_all(root.join("dist")).unwrap();
    fs::write(root.join("dist/bundle.js"), "console.log(1);\n").unwrap();

    let matcher = FilterMatcher::new(&[], &[]);
    let files = collect_files(root, &matcher);
    let rels: Vec<String> = files
        .iter()
        .map(|p| {
            p.strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();

    assert!(rels.contains(&"src/keep.ts".to_string()), "rels: {:?}", rels);
    assert!(rels.contains(&"packages/web/index.ts".to_string()), "rels: {:?}", rels);
    assert!(
        rels.contains(&".github/workflows/ci.yml".to_string()),
        "hidden files should still be kept: {:?}",
        rels
    );
    assert!(!rels.contains(&"custom_ignored/secret.ts".to_string()));
    assert!(!rels.contains(&"src/auto.gen.ts".to_string()));
    assert!(!rels.contains(&"packages/web/local-cache/tmp.ts".to_string()));
    assert!(!rels.contains(&"dist/bundle.js".to_string()));

    let outputs = expand_globs_with_gitignore(
        root,
        &["dist/**/*.js".to_string()],
        &[],
        &matcher,
        false,
    )
    .unwrap();
    assert_eq!(outputs.len(), 1);

    let map = build_map(root, &matcher, 4, 15, false).unwrap();
    assert!(!map.tree.contains("custom_ignored"));
    assert!(!map.tree.contains("local-cache"));
    assert!(map.tree.contains("keep.ts"));
}

#[test]
fn map_collapses_dense_subdirectories_and_supports_no_stats() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    fs::create_dir_all(root.join("packages")).unwrap();
    for i in 0..10 {
        let sub = root.join(format!("packages/pkg_{:02}", i));
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("index.ts"), "export const x = 1;\nexport const y = 2;\n").unwrap();
    }
    for i in 0..6 {
        fs::write(root.join(format!("packages/f{}.ts", i)), "export const a = 1;\n").unwrap();
    }

    let matcher = FilterMatcher::new(&[], &[]);
    let summary = build_map(root, &matcher, 4, 3, false).unwrap();
    assert!(
        summary.tree.contains("... (+7 dirs)"),
        "expected collapsed dirs in tree:\n{}",
        summary.tree
    );
    assert!(
        summary.tree.contains("... (+3 files:"),
        "expected collapsed files in tree:\n{}",
        summary.tree
    );
    assert_eq!(summary.files, 16);
    assert_eq!(summary.total_lines, 26);

    let fast = build_map_with_options(root, &matcher, 4, 3, false, false).unwrap();
    assert_eq!(fast.files, 16);
    assert_eq!(fast.total_lines, 0);
    assert!(fast.tree.contains("... (+7 dirs)"));
}

#[test]
fn parsers_strip_turbo_prefixes_and_parse_eslint_and_vitest() {
    assert_eq!(
        ParserKind::from_str_or_cmd(Some("eslint"), None),
        ParserKind::Eslint
    );
    assert_eq!(
        ParserKind::from_str_or_cmd(Some("vitest"), None),
        ParserKind::Vitest
    );
    assert_eq!(
        ParserKind::from_str_or_cmd(None, Some("pnpm exec eslint .")),
        ParserKind::Eslint
    );
    assert_eq!(
        ParserKind::from_str_or_cmd(None, Some("pnpm vitest run")),
        ParserKind::Vitest
    );
    assert_eq!(
        ParserKind::from_str_or_cmd(None, Some("pnpm vite build")),
        ParserKind::Vite
    );

    assert_eq!(
        strip_turbo_prefix("web:check-types: src/App.tsx(10,2): error TS2339: nope"),
        "src/App.tsx(10,2): error TS2339: nope"
    );
    assert_eq!(
        strip_turbo_prefix("@chesscad/ui:lint:   12:5  error  Bad  no-any"),
        "  12:5  error  Bad  no-any"
    );
    assert_eq!(
        strip_turbo_prefix("C:\\repo\\src\\App.tsx:10:5: error"),
        "C:\\repo\\src\\App.tsx:10:5: error"
    );
    assert_eq!(
        strip_turbo_prefix("src/App.tsx:42:10 - error TS2339: nope"),
        "src/App.tsx:42:10 - error TS2339: nope"
    );

    let turbo_tsc = "\
web:check-types: src/App.tsx(42,10): error TS2339: Property 'foo' does not exist.
@chesscad/core:check-types: src/board.ts:12:3 - error TS2322: Type 'string' is not assignable.
";
    let tsc_diags = extract_diagnostics(ParserKind::Tsc, turbo_tsc, 1);
    assert_eq!(tsc_diags.len(), 2);
    assert_eq!(tsc_diags[0].file.as_deref(), Some("src/App.tsx"));
    assert_eq!(tsc_diags[0].code.as_deref(), Some("TS2339"));
    assert_eq!(tsc_diags[1].file.as_deref(), Some("src/board.ts"));
    assert_eq!(tsc_diags[1].code.as_deref(), Some("TS2322"));

    let eslint_stylish = "\
@chesscad/web:lint: C:\\repo\\src\\App.tsx
@chesscad/web:lint:   12:5   error    Unexpected any. Specify a different type  @typescript-eslint/no-explicit-any
@chesscad/web:lint:   18:10  warning  'foo' is defined but never used           no-unused-vars
@chesscad/web:lint:
@chesscad/web:lint: ✖ 2 problems (1 error, 1 warning)
";
    let eslint_diags = extract_diagnostics(ParserKind::Eslint, eslint_stylish, 1);
    assert_eq!(eslint_diags.len(), 2);
    assert_eq!(eslint_diags[0].file.as_deref(), Some("C:/repo/src/App.tsx"));
    assert_eq!(eslint_diags[0].line, Some(12));
    assert_eq!(eslint_diags[0].column, Some(5));
    assert_eq!(
        eslint_diags[0].code.as_deref(),
        Some("@typescript-eslint/no-explicit-any")
    );
    assert_eq!(eslint_diags[1].code.as_deref(), Some("no-unused-vars"));

    let eslint_unix = "src/a.ts:3:7: Missing semicolon [Error/semi]\n";
    let unix_diags = extract_diagnostics(ParserKind::Eslint, eslint_unix, 1);
    assert_eq!(unix_diags.len(), 1);
    assert_eq!(unix_diags[0].file.as_deref(), Some("src/a.ts"));
    assert_eq!(unix_diags[0].line, Some(3));
    assert_eq!(unix_diags[0].code.as_deref(), Some("semi"));

    let eslint_compact = "src/b.ts: line 9, col 2, Error - Unexpected console statement. (no-console)\n";
    let compact_diags = extract_diagnostics(ParserKind::Eslint, eslint_compact, 1);
    assert_eq!(compact_diags.len(), 1);
    assert_eq!(compact_diags[0].file.as_deref(), Some("src/b.ts"));
    assert_eq!(compact_diags[0].line, Some(9));
    assert_eq!(compact_diags[0].code.as_deref(), Some("no-console"));

    let vitest_raw = "\
@chesscad/core:test:  × src/engine.test.ts > Engine > computes legal moves
@chesscad/core:test: ⎯⎯⎯ Failed Tests 1 ⎯⎯⎯
@chesscad/core:test:  FAIL  src/engine.test.ts > Engine > computes legal moves
@chesscad/core:test: AssertionError: expected 20 to be 21 // Object.is equality
@chesscad/core:test:  ❯ src/engine.test.ts:42:18
@chesscad/core:test: ⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯[1/1]⎯
@chesscad/core:test: Test Files  1 failed (1)
";
    let vitest_diags = extract_diagnostics(ParserKind::Vitest, vitest_raw, 1);
    assert_eq!(vitest_diags.len(), 1, "diags: {:?}", vitest_diags);
    assert_eq!(vitest_diags[0].file.as_deref(), Some("src/engine.test.ts"));
    assert_eq!(vitest_diags[0].line, Some(42));
    assert_eq!(vitest_diags[0].column, Some(18));
    assert_eq!(vitest_diags[0].code.as_deref(), Some("vitest"));
    assert!(vitest_diags[0].message.contains("Engine > computes legal moves"));
    assert!(vitest_diags[0].message.contains("AssertionError: expected 20 to be 21"));
}

#[test]
fn comment_lexer_handles_jsx_apostrophes_and_multiline_escapes() {
    let tsx_src = "\
export function Banner() {
    return (
        <div>
            <p>L'echiquier est pret</p>
            <a href=\"https://example.com//docs\">Docs</a>
        </div>
    );
}
// real comment on line 9
";
    let diags = scan_comments_in_source("src/Banner.tsx", "tsx", tsx_src, &[]);
    assert_eq!(diags.len(), 1, "unexpected diags: {:?}", diags);
    assert_eq!(diags[0].line, Some(9));

    let js_continued = "const a = 'hello \\\n// not a comment';\r\nconst b = \"hi \\\r\n// still not a comment\";\r\nconst c = `tmpl\n// also not a comment\n`;\n";
    assert!(
        scan_comments_in_source("src/str.ts", "ts", js_continued, &[]).is_empty()
    );

    let rust_multiline = "const S: &str = \"line1\n// not a comment\n\";\n";
    assert!(
        scan_comments_in_source("src/s.rs", "rs", rust_multiline, &[]).is_empty()
    );
}

#[test]
fn audit_incremental_since_and_staged_and_json_parity() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };

    git(&["init", "-q"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "user.name", "Test"]);

    fs::create_dir_all(root.join("src/locales")).unwrap();
    fs::write(root.join("src/legacy.ts"), "// legacy comment\nexport const old = 1;\n").unwrap();
    fs::write(root.join("src/clean.ts"), "export const clean = 1;\n").unwrap();
    fs::write(root.join("src/locales/en.json"), r#"{"ok": "OK"}"#).unwrap();
    fs::write(root.join("src/locales/fr.json"), r#"{"ok": "OK"}"#).unwrap();
    fs::write(
        root.join("nexenal.toml"),
        r#"
[audit.no_comments]
enabled = true
include = ["src/**/*.ts"]

[[audit.json_parity]]
id = "locales"
files = ["src/locales/*.json"]
"#,
    )
    .unwrap();

    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "init"]);

    let bin = env!("CARGO_BIN_EXE_nexenal");

    let full_out = std::process::Command::new(bin)
        .args(["audit", "--ai", "--dir", &root.to_string_lossy()])
        .output()
        .unwrap();
    assert!(!full_out.status.success());

    fs::write(root.join("src/clean.ts"), "export const clean = 2;\n").unwrap();
    let since_ok = std::process::Command::new(bin)
        .args(["audit", "--since", "HEAD", "--ai", "--dir", &root.to_string_lossy()])
        .output()
        .unwrap();
    assert!(
        since_ok.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&since_ok.stdout),
        String::from_utf8_lossy(&since_ok.stderr)
    );

    fs::write(root.join("src/clean.ts"), "// bad new comment\nexport const clean = 2;\n").unwrap();
    let since_fail = std::process::Command::new(bin)
        .args(["audit", "--since", "HEAD", "--ai", "--dir", &root.to_string_lossy()])
        .output()
        .unwrap();
    assert!(!since_fail.status.success());
    let fail_stdout = String::from_utf8_lossy(&since_fail.stdout);
    assert!(fail_stdout.contains("src/clean.ts:1"), "got: {}", fail_stdout);
    assert!(!fail_stdout.contains("src/legacy.ts"), "got: {}", fail_stdout);

    git(&["add", "src/clean.ts"]);
    let staged_fail = std::process::Command::new(bin)
        .args(["audit", "--staged", "--ai", "--dir", &root.to_string_lossy()])
        .output()
        .unwrap();
    assert!(!staged_fail.status.success());
    let staged_stdout = String::from_utf8_lossy(&staged_fail.stdout);
    assert!(staged_stdout.contains("src/clean.ts:1"), "got: {}", staged_stdout);

    fs::write(root.join("src/clean.ts"), "export const clean = 2;\n").unwrap();
    git(&["add", "src/clean.ts"]);
    fs::write(
        root.join("src/locales/en.json"),
        r#"{"ok": "OK", "extra": "Extra"}"#,
    )
    .unwrap();
    let parity_fail = std::process::Command::new(bin)
        .args(["audit", "--since", "HEAD", "--ai", "--dir", &root.to_string_lossy()])
        .output()
        .unwrap();
    assert!(!parity_fail.status.success());
    let parity_stdout = String::from_utf8_lossy(&parity_fail.stdout);
    assert!(
        parity_stdout.contains("src/locales/fr.json") && parity_stdout.contains("extra"),
        "expected json_parity failure on untouched sibling locale, got: {}",
        parity_stdout
    );
}

#[test]
fn replace_weird_chars_protects_code_apostrophes_and_cleans_prose() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("src/app.ts"),
        "export const msg = 'L\u{2019}echiquier\u{00A0}\u{2014}\u{00A0}ok';\n",
    )
    .unwrap();
    fs::write(
        root.join("README.md"),
        "L\u{2019}echiquier\u{00A0}\u{2014}\u{00A0}guide\n",
    )
    .unwrap();

    let cfg = Config::default();
    replace::execute(
        replace::ReplaceOptions {
            ext: "*".into(),
            dir: root.to_string_lossy().into_owned(),
            ignore: vec![],
            ruleset: Some("weird-chars".into()),
            rule: None,
            find: None,
            replace: None,
            use_regex: false,
            dry_run: false,
            quiet: true,
        },
        &cfg,
    )
    .unwrap();

    let ts_after = fs::read_to_string(root.join("src/app.ts")).unwrap();
    assert_eq!(
        ts_after,
        "export const msg = 'L\u{2019}echiquier - ok';\n",
        "code apostrophe should be preserved while spaces/dashes are cleaned"
    );

    let md_after = fs::read_to_string(root.join("README.md")).unwrap();
    assert_eq!(md_after, "L'echiquier - guide\n");
}

#[test]
fn turbo_auto_parser_combines_tsc_eslint_and_vitest() {
    assert_eq!(
        ParserKind::from_str_or_cmd(None, Some("pnpm turbo run check-types lint test")),
        ParserKind::Auto
    );
    assert_eq!(
        ParserKind::from_str_or_cmd(Some("turbo"), None),
        ParserKind::Auto
    );

    let mixed_turbo = "\
web:check-types: src/App.tsx(14,3): error TS2339: Property 'bar' does not exist.
@chesscad/ui:lint: src/Button.tsx
@chesscad/ui:lint:   8:5  error  Unexpected any  @typescript-eslint/no-explicit-any
@chesscad/core:test:  FAIL  src/board.test.ts > Board > parses fen
@chesscad/core:test: AssertionError: expected false to be true
@chesscad/core:test:  ❯ src/board.test.ts:22:10
";
    let diags = extract_diagnostics(ParserKind::Auto, mixed_turbo, 1);
    assert_eq!(diags.len(), 3, "diags: {:?}", diags);
    assert!(diags.iter().any(|d| d.code.as_deref() == Some("TS2339")));
    assert!(
        diags
            .iter()
            .any(|d| d.code.as_deref() == Some("@typescript-eslint/no-explicit-any"))
    );
    assert!(diags.iter().any(|d| d.code.as_deref() == Some("vitest")));
}

#[test]
fn check_since_propagates_incremental_audit_without_poisoning_cache() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };

    git(&["init", "-q"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "user.name", "Test"]);

    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/legacy.ts"), "// legacy comment\nexport const old = 1;\n").unwrap();
    fs::write(root.join("src/app.ts"), "export const v = 1;\n").unwrap();
    fs::write(
        root.join("nexenal.toml"),
        r#"
[audit.no_comments]
enabled = true
include = ["src/**/*.ts"]

[tasks.audit]
builtin = "audit"
inputs = ["src/**/*.ts", "nexenal.toml"]
"#,
    )
    .unwrap();

    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "init"]);

    fs::write(root.join("src/app.ts"), "export const v = 2;\n").unwrap();

    let bin = env!("CARGO_BIN_EXE_nexenal");

    let since_out = std::process::Command::new(bin)
        .args(["check", "--since", "HEAD", "--ai", "--dir", &root.to_string_lossy()])
        .output()
        .unwrap();
    assert!(
        since_out.status.success(),
        "incremental check --since should pass: {}\n{}",
        String::from_utf8_lossy(&since_out.stdout),
        String::from_utf8_lossy(&since_out.stderr)
    );

    let full_out = std::process::Command::new(bin)
        .args(["check", "--ai", "--dir", &root.to_string_lossy()])
        .output()
        .unwrap();
    assert!(
        !full_out.status.success(),
        "full check must still catch legacy.ts and not use an incremental cache entry"
    );
    let full_stdout = String::from_utf8_lossy(&full_out.stdout);
    assert!(full_stdout.contains("src/legacy.ts:1"), "got: {}", full_stdout);
}
