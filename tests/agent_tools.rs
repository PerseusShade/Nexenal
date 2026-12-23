use nexenal::budget::{Limit, estimate_tokens, fair_shares, fit_lines};
use nexenal::commands::diff::{SymbolChanges, compare_symbols};
use nexenal::commands::hook::respond;
use nexenal::parsers::{
    ParserKind, extract_diagnostics, success_diagnostics, success_summary,
};
use nexenal::symbols::{Lang, extract};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nexenal"))
        .current_dir(root)
        .args(args)
        .output()
        .unwrap()
}

fn stdout(root: &Path, args: &[&str]) -> String {
    String::from_utf8_lossy(&run(root, args).stdout).into_owned()
}

fn git(root: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?}: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

fn write(root: &Path, path: &str, text: &str) {
    let target = root.join(path);
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(target, text).unwrap();
}

fn repo(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    git(tmp.path(), &["init", "-q"]);
    git(tmp.path(), &["config", "user.email", "test@example.com"]);
    git(tmp.path(), &["config", "user.name", "Test"]);
    git(tmp.path(), &["config", "core.autocrlf", "false"]);
    for (path, text) in files {
        write(tmp.path(), path, text);
    }
    git(tmp.path(), &["add", "-A"]);
    git(tmp.path(), &["commit", "-q", "-m", "init"]);
    tmp
}

fn numbered(count: usize) -> String {
    (1..=count).map(|i| format!("line {}\n", i)).collect()
}

fn names(lang: Lang, source: &str) -> Vec<String> {
    extract(lang, source)
        .symbols
        .iter()
        .map(|s| {
            format!(
                "{}{} {}:{}",
                if s.public { "+" } else { "" },
                s.kind,
                s.full_name(),
                s.range()
            )
        })
        .collect()
}

const CARGO_FAILURES: &str = include_str!("fixtures/cargo_failures.txt");

#[test]
fn cargo_parser_reports_the_cause_of_each_failed_test() {
    let found: Vec<String> = extract_diagnostics(ParserKind::Cargo, CARGO_FAILURES, 101)
        .iter()
        .map(|d| d.format_compact())
        .collect();
    assert_eq!(
        found,
        vec![
            "src/lib.rs:4:49 [panic:plain] index out of bounds: the len is 0 but the index is 0",
            "src/lib.rs:2:15 [panic:values] assertion `left == right` failed: somme | left: 2 | right: 3",
            "[test-failed] test returns_err FAILED: Error: \"boom\"",
            "[test-failed] test no_panic FAILED: note: test did not panic as expected at src\\lib.rs:9:4",
        ]
    );

    let old_format = "thread 'main' panicked at src/main.rs:3:5:\nboom\n";
    let found = extract_diagnostics(ParserKind::Cargo, old_format, 101);
    assert_eq!(found[0].format_compact(), "src/main.rs:3:5 [panic:main] boom");
}

#[test]
fn check_runs_quoted_commands_and_keeps_their_exit_code() {
    let tmp = TempDir::new().unwrap();
    let nested = if cfg!(windows) {
        r#"cmd /c "exit 3""#
    } else {
        r#"sh -c "exit 3""#
    };
    write(
        tmp.path(),
        "nexenal.toml",
        &format!(
            "[tasks.quoted]\ncmd = '{}'\n[tasks.text]\ncmd = 'echo \"a b\"> out.txt'\n",
            nested
        ),
    );
    let out = run(tmp.path(), &["check", "--ai"]);
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(!out.status.success(), "{}", text);
    assert!(text.contains("FAIL [quoted] (1/2 failed"), "{}", text);
    assert!(!fs::read_to_string(tmp.path().join("out.txt")).unwrap().contains('\\'));
}

#[test]
fn check_marks_allowed_failures() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "nexenal.toml",
        "[tasks.lint]\ncmd = 'exit 2'\nallow_fail = true\n",
    );
    let text = stdout(tmp.path(), &["check", "--ai"]);
    assert!(text.starts_with("OK [lint(failed, allowed)]"), "{}", text);
}

#[test]
fn cache_tracks_inputs_hidden_by_global_ignores() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write(root, ".gitignore", "secret.txt\n");
    write(
        root,
        "nexenal.toml",
        "[tasks.t]\ncmd = 'echo run'\ninputs = ['assets/**', 'Cargo.lock', 'secret.txt']\n",
    );
    let inputs = [
        "assets/config.json",
        "assets/logo.svg",
        "assets/build/a.txt",
        "Cargo.lock",
        "secret.txt",
    ];
    for path in inputs {
        write(root, path, "v1");
    }
    write(root, "assets/node_modules/x.js", "v1");
    let check = || stdout(root, &["check", "--ai"]);
    assert!(check().starts_with("OK [t]"));
    assert!(check().starts_with("OK [t(cached)]"));
    for path in inputs {
        write(root, path, "v2");
        assert!(check().starts_with("OK [t]"), "{} must invalidate", path);
        assert!(check().starts_with("OK [t(cached)]"));
    }
    write(root, "assets/node_modules/x.js", "v2");
    assert!(check().starts_with("OK [t(cached)]"));
}

#[test]
fn cache_ignores_tasks_whose_inputs_match_nothing() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "nexenal.toml",
        "[tasks.t]\ncmd = 'echo run'\ninputs = ['typo/**']\n",
    );
    for _ in 0..2 {
        assert!(stdout(tmp.path(), &["check", "--ai"]).starts_with("OK [t]"));
    }
}

#[test]
fn cached_audit_follows_preset_rules_and_required_files() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("app");
    write(&root, "src/a.ts", "let x = FORBIDDEN;\n");
    write(&root, "NOTICE", "x\n");
    write(tmp.path(), "preset.toml", "[audit]\nrequire_files = ['NOTICE']\n");
    write(
        &root,
        "nexenal.toml",
        "extends = '../preset.toml'\n[tasks.audit]\nbuiltin = 'audit'\ninputs = ['src/**']\n",
    );
    let check = || stdout(&root, &["check", "--ai"]);
    assert!(check().starts_with("OK [audit]"));
    assert!(check().starts_with("OK [audit(cached)]"));
    fs::remove_file(root.join("NOTICE")).unwrap();
    assert!(check().contains("[require-file]"));
    write(&root, "NOTICE", "x\n");
    write(
        tmp.path(),
        "preset.toml",
        "[[audit.forbid]]\nid = 'no'\npattern = 'FORBIDDEN'\ninclude = ['src/**']\n",
    );
    assert!(check().starts_with("FAIL [audit]"));
}

#[test]
fn diff_keeps_accents_renames_new_files_and_dashed_lines() {
    let tmp = repo(&[
        ("été/café.txt", "a\n"),
        ("q.sql", "-- important\nSELECT 1;\n"),
        ("src/old.txt", &numbered(30)),
        ("app/[id].tsx", "const a = 1;\n"),
        ("app/i.tsx", "const b = 1;\n"),
    ]);
    let root = tmp.path();
    write(root, "été/café.txt", "b\n");
    write(root, "q.sql", "++ kept\nSELECT 1;\n");
    write(root, "app/[id].tsx", "const a = 2;\n");
    write(root, "app/i.tsx", "const b = 2;\n");
    write(root, "new file.txt", "fresh\n");
    git(root, &["mv", "src/old.txt", "src/new.txt"]);
    write(root, "src/new.txt", &(numbered(30) + "line 31\n"));

    let text = stdout(root, &["diff", "--ai", "--base", "HEAD"]);
    for wanted in [
        "DIFF [6 file(s), +6 -4]",
        "  M été/café.txt (+1 -1)\n",
        "--- été/café.txt\n@@ -1 +1 @@\n-a\n+b\n",
        "--- important\n+++ kept\n",
        "  R src/old.txt -> src/new.txt (+1 -0)\n",
        "+line 31\n",
        "--- new file.txt (new file)\n+fresh\n",
        "--- app/[id].tsx\n@@ -1 +1 @@\n-const a = 1;\n+const a = 2;\n",
        "--- app/i.tsx\n@@ -1 +1 @@\n-const b = 1;\n+const b = 2;\n",
    ] {
        assert!(text.contains(wanted), "missing {:?} in:\n{}", wanted, text);
    }
    assert!(!text.contains("+line 30"), "{}", text);

    let sub = stdout(&root.join("été"), &["diff", "--ai"]);
    assert!(sub.contains("DIFF [1 file(s)") && sub.contains("--- été/café.txt"), "{}", sub);
}

#[test]
fn since_sees_accented_paths_and_the_old_side_of_renames() {
    let tmp = repo(&[
        ("été/a.txt", "1\n"),
        ("old/b.txt", "1\n2\n3\n"),
        (
            "nexenal.toml",
            "[tasks.accent]\ncmd = 'echo a'\ninputs = ['été/**']\n[tasks.old]\ncmd = 'echo b'\ninputs = ['old/**']\n",
        ),
    ]);
    let root = tmp.path();
    write(root, "été/a.txt", "2\n");
    let text = stdout(root, &["check", "--ai", "--since", "HEAD"]);
    assert!(text.starts_with("OK [accent]"), "{}", text);
    fs::create_dir_all(root.join("new")).unwrap();
    git(root, &["mv", "old/b.txt", "new/b.txt"]);
    let text = stdout(root, &["check", "--ai", "--since", "HEAD", "--no-cache"]);
    assert!(text.starts_with("OK [accent, old]"), "{}", text);
}

#[test]
fn diff_shares_lines_and_gives_a_command_for_the_rest() {
    let tmp = repo(&[("a.txt", "x\n"), ("b.txt", "x\n"), ("c.txt", "x\n")]);
    let root = tmp.path();
    write(root, "a.txt", &numbered(200));
    write(root, "b.txt", "y\n");
    let text = stdout(root, &["diff", "--ai", "--max-lines", "40"]);
    assert!(text.contains("  M a.txt (+200 -1) [patch cut: 36 of 203 lines]"), "{}", text);
    assert!(text.contains("  M b.txt (+1 -1)\n"), "{}", text);
    assert!(text.contains("-x\n+y\n"), "{}", text);
    let command = "nexenal diff --ai --max-lines 203 a.txt";
    assert!(text.contains(&format!("(+167 patch lines omitted; see them with: {})", command)));

    let args: Vec<&str> = command.split(' ').skip(1).collect();
    let full = stdout(root, &args);
    assert!(full.contains("+line 200\n") && !full.contains("omitted"), "{}", full);
    assert!(!full.contains("b.txt"), "{}", full);

    assert!(stdout(root, &["diff", "--ai", "c.txt"]).contains("c.txt (no change)"));
    assert!(!run(root, &["diff", "--ai", "nope.txt"]).status.success());

    let small = stdout(root, &["diff", "--ai", "--max-lines", "9"]);
    assert!(small.contains("a.txt (+200 -1) [patch omitted: 203 lines]"), "{}", small);
    assert!(small.contains("-x\n+y\n"), "{}", small);

    let default = stdout(root, &["diff", "--ai"]);
    assert!(default.contains("+line 200\n") && !default.contains("omitted"), "{}", default);

    let budget = stdout(root, &["diff", "--ai", "--budget", "200"]);
    assert!(estimate_tokens(&budget) < 260, "{}", budget);
    assert!(budget.contains("patch cut"), "{}", budget);
}

#[test]
fn diff_shows_an_ignored_file_only_when_named() {
    let tmp = repo(&[("Cargo.lock", "1\n")]);
    write(tmp.path(), "Cargo.lock", "2\n");
    assert!(stdout(tmp.path(), &["diff", "--ai"]).starts_with("OK [diff: clean, 1 ignored]"));
    assert!(stdout(tmp.path(), &["diff", "--ai", "Cargo.lock"]).contains("-1\n+2\n"));
}

#[test]
fn diff_reports_conflicts_and_commit_ranges() {
    let tmp = repo(&[("a.txt", "base\n")]);
    let root = tmp.path();
    git(root, &["checkout", "-q", "-b", "side"]);
    write(root, "a.txt", "side\n");
    git(root, &["commit", "-qam", "side"]);
    git(root, &["checkout", "-q", "-"]);
    write(root, "a.txt", "main\n");
    git(root, &["commit", "-qam", "main"]);
    write(root, "untracked.txt", "x\n");
    let range = stdout(root, &["diff", "--ai", "--base", "HEAD~1..HEAD"]);
    assert!(range.contains("-base\n+main\n") && !range.contains("untracked"), "{}", range);

    let merge = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["merge", "side"])
        .output()
        .unwrap();
    assert!(!merge.status.success());
    let text = stdout(root, &["diff", "--ai"]);
    assert!(text.contains("  U a.txt") && text.contains("<<<<<<<"), "{}", text);
}

#[test]
fn diff_symbols_lists_added_modified_and_removed() {
    let old = "use a;\nstruct S;\nimpl S {\n    fn keep() {}\n    fn edit() { 1 }\n}\nfn gone() {}\n";
    let new = "use b;\nstruct S;\nimpl S {\n    fn keep() {}\n    fn edit() { 2 }\n    fn more() {}\n}\n";
    assert_eq!(
        compare_symbols(Lang::Rust, old, Lang::Rust, new),
        SymbolChanges {
            added: vec!["S::more:6".to_string()],
            modified: vec!["S::edit:5".to_string()],
            removed: vec!["gone:7".to_string()],
            outside_symbols: true,
            syntax_errors: false,
        }
    );

    let tmp = repo(&[("a.rs", old), ("b.py", "def f():\n    pass\n")]);
    write(tmp.path(), "a.rs", new);
    fs::remove_file(tmp.path().join("b.py")).unwrap();
    write(tmp.path(), "c.go", "package c\n\nfunc New() {}\n");
    git(tmp.path(), &["add", "a.rs"]);
    let staged = stdout(tmp.path(), &["diff", "--ai", "--symbols", "--staged"]);
    assert!(staged.contains("    + S::more:6\n    ~ S::edit:5\n    - gone:7\n"), "{}", staged);
    let all = stdout(tmp.path(), &["diff", "--ai", "--symbols", "--base", "HEAD"]);
    assert!(all.contains("    - f:1-2\n") && all.contains("    + New:3\n"), "{}", all);
    assert!(!all.contains("@@"), "{}", all);
}

#[test]
fn symbols_cover_rust() {
    let source = "/// doc\n#[derive(Debug)]\npub struct A<T>(T);\npub(super) const fn f() {\n    fn inner() {}\n}\nimpl<T> std::fmt::Display for A<T> {\n    fn fmt(&self) {}\n}\nimpl A<u8> {\n    pub unsafe fn go(&self) {}\n}\npub trait T { fn t(&self); }\npub mod m { pub static S: u8 = 1; }\npub type R = u8;\npub const C: u8 = 1;\nenum E {}\n";
    assert_eq!(
        names(Lang::Rust, source),
        vec![
            "+struct A:1-3",
            "+fn f:4-6",
            "fn f::inner:5",
            "impl impl Display for A:7-9",
            "fn A::fmt:8",
            "impl impl A:10-12",
            "+fn A::go:11",
            "+trait T:13",
            "+fn T::t:13",
            "+mod m:14",
            "+static m::S:14",
            "+type R:15",
            "+const C:16",
            "enum E:17",
        ]
    );
}

#[test]
fn symbols_cover_go_python_and_typescript() {
    assert_eq!(
        names(
            Lang::Go,
            "package a\n\n// W works.\ntype W struct {\n\tA int\n}\n\nconst (\n\tX = 1\n\ty = 2\n)\n\nfunc (w *W) Run() {}\nfunc new() {}\n"
        ),
        vec![
            "+type W:3-6",
            "+const X:9",
            "const y:10",
            "+method W::Run:13",
            "func new:14"
        ]
    );
    assert_eq!(
        names(
            Lang::Python,
            "MAX = 1\n\n@deco\ndef f():\n    def g(): pass\n\nclass A:\n    x = 1\n    async def _m(self): pass\n"
        ),
        vec![
            "+const MAX:1",
            "+def f:3-5",
            "def f::g:5",
            "+class A:7-9",
            "+field A::x:8",
            "def A::_m:9"
        ]
    );
    assert_eq!(
        names(
            Lang::Tsx,
            "export default function Table() {\n    const onClick = useCallback(() => go(), []);\n    const rows = list.map((r) => <b>{r}</b>);\n    return <div />;\n}\nexport abstract class S { private a = 1; run = () => 2; abstract go(): void; }\nexport enum Color { A }\nexport let count = 0;\nconst hidden = 1, later = 2;\nexport { later };\ninterface P { a: string }\n"
        ),
        vec![
            "+function Table:1-5",
            "function Table::onClick:2",
            "+class S:6",
            "field S::a:6",
            "+method S::run:6",
            "+method S::go:6",
            "+enum Color:7",
            "+let count:8",
            "const hidden:9",
            "+const later:9",
            "interface P:11",
        ]
    );
}

#[test]
fn symbols_cover_markdown_and_survive_broken_code() {
    let doc = "---\ntitle: x\n---\n# Top\n\n## Install\n\n```bash\n# not a title\n```\n\n### Linux\ntext\n\n## Usage\nend\n";
    assert_eq!(
        names(Lang::Markdown, doc),
        vec![
            "section Top:4-16",
            "section Top::Install:6-13",
            "section Top::Install::Linux:12-13",
            "section Top::Usage:15-16"
        ]
    );
    let broken = extract(Lang::Rust, "fn a( {{{\npub fn ok() {}\n");
    assert!(broken.syntax_errors);
}

#[test]
fn map_shows_lines_and_never_hides_symbols_silently() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let mut source = String::from("pub struct A;\nimpl A {\n");
    for i in 0..14 {
        source.push_str(&format!("    pub fn m{}() {{}}\n", i));
    }
    source.push_str("}\npub fn last() {\n}\n");
    write(root, "src/a.rs", &source);
    write(root, "src/deep/er/b.txt", "x\n");
    let text = stdout(root, &["map", "--ai", "--symbols"]);
    assert!(text.contains("src/a.rs: A:1, m0:3,"), "{}", text);
    assert!(text.contains("last:18-19, (+4)"), "{}", text);
    assert!(text.contains("(+4 symbols hidden; show all with --max-symbols 0)"), "{}", text);
    let full = stdout(root, &["map", "--ai", "--symbols", "--max-symbols", "0"]);
    assert!(full.contains("m13:16") && !full.contains("hidden"), "{}", full);

    let shallow = stdout(root, &["map", "--ai", "--max-depth", "2"]);
    assert!(shallow.contains("deep/ (+1 files below --max-depth)"), "{}", shallow);

    let budget = stdout(root, &["map", "--ai", "--symbols", "--budget", "70"]);
    assert!(estimate_tokens(&budget) <= 70, "{}", budget);
    assert!(budget.contains("reduced to fit --budget 70; the full map needs --budget"), "{}", budget);
}

#[test]
fn init_agents_prints_without_writing() {
    let tmp = TempDir::new().unwrap();
    let text = stdout(tmp.path(), &["init", "--agents"]);
    assert!(text.starts_with("## Nexenal\n"));
    assert!(text.contains("nexenal map --ai --symbols"));
    assert!(text.contains("nexenal check --ai"));
    assert!(!text.contains("nexenal show"));
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
}

#[test]
fn budget_shares_are_fair_and_bounded() {
    assert_eq!(fair_shares(&[2, 100, 10], 30), vec![2, 18, 10]);
    assert_eq!(fair_shares(&[5, 5], 100), vec![5, 5]);
    assert_eq!(fair_shares(&[], 10), Vec::<usize>::new());
    let long = vec!["x"; 50];
    let blocks = vec![long.clone(), vec!["y"; 3], long];
    assert_eq!(fit_lines(&blocks, Limit::Lines(13), 8), vec![10, 3, 0]);
}

#[test]
fn cargo_parser_keeps_the_explanation_of_compile_errors() {
    let raw = include_str!("fixtures/rustc_errors.txt");
    let found: Vec<String> = extract_diagnostics(ParserKind::Cargo, raw, 101)
        .iter()
        .map(|d| d.format_compact())
        .collect();
    assert_eq!(
        found,
        vec![
            "src/lib.rs:3:18 [E0308] mismatched types (expected `u32`, found `String`)",
            "src/lib.rs:14:9 [E0560] struct `P` has no field named `y` (unknown field; help: a field with a similar name exists)",
            "src/lib.rs:8:5 [E0382] borrow of moved value: `v` (move occurs because `v` has type `Vec<u8>`, which does not implement the `Copy` trait; value moved here; value borrowed here after move)",
        ]
    );
}

fn script(root: &Path, name: &str, lines: usize, code: i32) -> Vec<String> {
    let mut body = String::new();
    if cfg!(windows) {
        body.push_str("@echo off\r\n");
        for i in 1..=lines {
            body.push_str(&format!("echo row {}\r\n", i));
        }
        body.push_str(&format!("exit /b {}\r\n", code));
        write(root, &format!("{}.cmd", name), &body);
        vec!["cmd".into(), "/c".into(), format!(".\\{}.cmd", name)]
    } else {
        for i in 1..=lines {
            body.push_str(&format!("echo row {}\n", i));
        }
        body.push_str(&format!("exit {}\n", code));
        write(root, name, &body);
        vec!["sh".into(), name.into()]
    }
}

#[test]
fn exec_keeps_exit_codes_and_the_full_log() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write(root, "nexenal.toml", "[project]\nname = 'x'\n");
    let short = script(root, "short", 3, 0);
    let long = script(root, "long", 200, 7);
    let exec = |command: &[String]| {
        let mut args = vec!["exec", "--"];
        args.extend(command.iter().map(String::as_str));
        run(root, &args)
    };

    let out = exec(&short);
    let text = String::from_utf8_lossy(&out.stdout).replace('\r', "");
    assert!(out.status.success());
    assert!(text.starts_with("OK [") && text.ends_with("row 1\nrow 2\nrow 3\n"), "{}", text);
    assert!(!root.join(".nexenal/logs").exists());

    let out = exec(&long);
    let text = String::from_utf8_lossy(&out.stdout).replace('\r', "");
    assert_eq!(out.status.code(), Some(7));
    assert!(text.starts_with("FAIL ["), "{}", text);
    assert!(text.contains("] exit 7 (") && text.contains("... (+141 lines)"), "{}", text);
    assert!(text.contains("row 15\n") && text.contains("row 200\n"), "{}", text);
    let log = text.lines().last().unwrap().strip_prefix("full output: ").unwrap();
    assert!(log.starts_with(".nexenal/logs/"), "{}", log);
    let saved = fs::read_to_string(root.join(log)).unwrap();
    assert_eq!(saved.lines().count(), 200);

    for _ in 0..22 {
        exec(&long);
    }
    assert_eq!(fs::read_dir(root.join(".nexenal/logs")).unwrap().count(), 20);
    run(root, &["clean", "logs"]);
    assert!(!root.join(".nexenal/logs").exists());
    assert!(!run(root, &["exec", "--", "no-such-command"]).status.success());
}

#[test]
fn check_failure_points_to_the_full_log() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write(root, "nexenal.toml", "[tasks.t]\ncmd = 'echo detail&& exit 4'\n");
    let text = stdout(root, &["check", "--ai"]);
    let log = text.lines().last().unwrap().trim().strip_prefix("full output: ").unwrap();
    assert!(fs::read_to_string(root.join(log)).unwrap().contains("detail"));
}

#[test]
fn exec_summaries_report_what_ran() {
    let two = "test result: ok. 3 passed; 0 failed; 1 ignored; 0 measured; 4 filtered out; finished in 0.1s\ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.1s\n";
    assert_eq!(
        success_summary(ParserKind::Cargo, two).as_deref(),
        Some("5 passed, 1 ignored, 4 filtered out")
    );
    assert_eq!(success_summary(ParserKind::Cargo, "Finished\n"), None);
    let warning = "warning: unused variable: `x`\n --> src/a.rs:2:9\n  |\n2 |     let x = 1;\n  |         ^ help: if this is intentional, prefix it with an underscore: `_x`\n\nwarning: `t` (lib) generated 1 warning\n";
    let found = success_diagnostics(ParserKind::Cargo, warning);
    assert_eq!(found.len(), 1);
    assert!(found[0].format_compact().starts_with("src/a.rs:2:9 [warning] unused variable: `x`"));
}

fn hook(root: &Path, tool: &str, input: Value) -> Option<Value> {
    let event = json!({
        "hook_event_name": "PreToolUse",
        "cwd": root.to_string_lossy(),
        "tool_name": tool,
        "tool_input": input
    });
    respond(&event.to_string())
        .unwrap()
        .map(|text| serde_json::from_str::<Value>(&text).unwrap()["hookSpecificOutput"].clone())
}

#[test]
fn hook_rewrites_only_simple_noisy_commands() {
    let root = Path::new(".");
    for (command, wanted) in [
        ("cargo test", "nexenal exec -- cargo test"),
        ("cargo test parser 2>&1 | tail -40", "nexenal exec -- cargo test parser"),
        ("cargo clippy --all-targets -- -D warnings 2>&1", "nexenal exec -- cargo clippy --all-targets -- -D warnings"),
        ("cd web && pnpm run build | head -n 20", "cd web && nexenal exec -- pnpm run build"),
        ("npx tsc --noEmit", "nexenal exec -- npx tsc --noEmit"),
        ("go test ./... | Select-Object -Last 30", "nexenal exec -- go test ./..."),
        ("cd a; cargo test", "cd a; nexenal exec -- cargo test"),
        ("cargo test && git push", "nexenal exec -- cargo test && git push"),
        (
            "sed -i 's/a;b/c && d/' x.rs\ncargo test 2>&1 | tail -40; cargo clippy | tail -3 ; git status",
            "sed -i 's/a;b/c && d/' x.rs\nnexenal exec -- cargo test; nexenal exec -- cargo clippy ; git status",
        ),
        (
            "cargo test 2>&1 | grep -E '^(error|FAIL)'; cargo clippy",
            "cargo test 2>&1 | grep -E '^(error|FAIL)'; nexenal exec -- cargo clippy",
        ),
        (
            "cargo test | tail -5 && cargo clippy",
            "cargo test | tail -5 && nexenal exec -- cargo clippy",
        ),
    ] {
        let answer = hook(root, "Bash", json!({ "command": command, "timeout": 9 })).unwrap();
        assert_eq!(answer["updatedInput"]["command"], wanted);
        assert_eq!(answer["updatedInput"]["timeout"], 9);
        assert!(answer["permissionDecision"].is_null());
    }
    for command in [
        "cargo test -- --nocapture",
        "cargo run",
        "echo 'cargo test; cargo build'",
        "echo 'cargo test",
        "cat > x.sh <<'EOF'\ncargo test\nEOF",
        "(cd a; cargo test)",
        "for i in 1 2; do cargo test; done",
        "cargo test | grep foo",
        "cargo test $(cat list)",
        "cargo test > out.txt",
        "go test -v ./...",
        "npm run dev",
        "npm install",
        "nexenal exec -- cargo test",
        "git diff",
        "",
    ] {
        assert_eq!(hook(root, "Bash", json!({ "command": command })), None, "{}", command);
    }
    let background = json!({ "command": "cargo test", "run_in_background": true });
    assert_eq!(hook(root, "Bash", background), None);
    assert_eq!(hook(root, "Read", json!({ "file_path": "src/big.rs" })), None);
    assert!(respond("not json").is_err());
    assert_eq!(respond("{\"hook_event_name\":\"Stop\"}").unwrap(), None);
}

#[test]
fn init_hooks_prints_valid_settings() {
    let tmp = TempDir::new().unwrap();
    let settings: Value =
        serde_json::from_str(&stdout(tmp.path(), &["init", "--hooks"])).unwrap();
    assert_eq!(settings["hooks"]["PreToolUse"][0]["matcher"], "Bash|PowerShell");
    assert_eq!(settings["hooks"]["PreToolUse"][0]["hooks"][0]["args"][0], "hook");
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
}
