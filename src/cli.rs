use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "nexenal")]
#[command(version = env!("CARGO_PKG_VERSION"))]
#[command(about = "Fast polyglot task runner, content-addressed cache, static auditor, and AI-first developer CLI")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Subcommand)]
pub enum Commands {
    #[command(about = "Run project tasks in parallel using DAG scheduling and BLAKE3 content caching")]
    Check {
        #[arg(help = "Specific task names to run (runs all default tasks when omitted)")]
        tasks: Vec<String>,
        #[arg(short, long, default_value = ".", help = "Directory to discover nexenal.toml from")]
        dir: String,
        #[arg(short, long, help = "Explicit path to a nexenal.toml manifest")]
        manifest: Option<String>,
        #[arg(long, value_name = "REF", help = "Run only tasks affected by git changes since REF (e.g. main, HEAD)")]
        since: Option<String>,
        #[arg(long, help = "Print the resolved task DAG in ASCII without running tasks")]
        graph: bool,
        #[arg(long, help = "Print the resolved task DAG as a Mermaid flowchart without running tasks")]
        mermaid: bool,
        #[arg(short, long, help = "Max parallel worker threads (defaults to CPU cores)")]
        jobs: Option<usize>,
        #[arg(long, help = "Bypass the BLAKE3 task cache and force execution")]
        no_cache: bool,
        #[arg(long, help = "Stop scheduling new tasks after the first failure")]
        fail_fast: bool,
        #[arg(long, default_value_t = 20, help = "Maximum number of diagnostic lines displayed")]
        max_errors: usize,
        #[arg(long, alias = "compact", help = "Emit token-minimal AI-friendly output (1 line on success, filtered errors on failure)")]
        ai: bool,
        #[arg(long, help = "Emit machine-readable JSON output")]
        json: bool,
    },

    #[command(about = "Show a filtered, token-minimal git diff excluding lockfiles and ignored paths")]
    Diff {
        #[arg(short, long, default_value = ".", help = "Target git repository directory")]
        dir: String,
        #[arg(value_name = "PATH", help = "Show only these files or directories (an exact file path bypasses ignore rules)")]
        paths: Vec<String>,
        #[arg(long, help = "Show staged changes only (git diff --cached)")]
        staged: bool,
        #[arg(long, value_name = "REF", help = "Diff working tree against a git ref (e.g. main, HEAD~1)")]
        base: Option<String>,
        #[arg(long, help = "Show per-file summary stats only, without patch hunks")]
        stat: bool,
        #[arg(long, conflicts_with = "stat", help = "List added, modified and removed symbols instead of the patch")]
        symbols: bool,
        #[arg(long, help = "Maximum number of patch lines to emit, shared fairly between files (default 400)")]
        max_lines: Option<usize>,
        #[arg(long, value_name = "TOKENS", conflicts_with = "max_lines", help = "Approximate output size in tokens (estimated as 4 characters per token)")]
        budget: Option<usize>,
        #[arg(short, long, help = "Additional ignore glob patterns")]
        ignore: Vec<String>,
        #[arg(long, alias = "compact", help = "Emit token-minimal AI-friendly diff output")]
        ai: bool,
        #[arg(long, help = "Emit machine-readable JSON output")]
        json: bool,
    },

    #[command(about = "Run deterministic static compliance rules defined in nexenal.toml")]
    Audit {
        #[arg(short, long, default_value = ".", help = "Target project directory")]
        dir: String,
        #[arg(short, long, help = "Explicit path to a nexenal.toml manifest")]
        manifest: Option<String>,
        #[arg(long, value_name = "REF", conflicts_with = "staged", help = "Audit only files changed since git REF (e.g. main, HEAD)")]
        since: Option<String>,
        #[arg(long, conflicts_with = "since", help = "Audit only git staged files")]
        staged: bool,
        #[arg(long, default_value_t = 25, help = "Maximum number of violations displayed")]
        max_errors: usize,
        #[arg(long, alias = "compact", help = "Emit token-minimal AI-friendly output")]
        ai: bool,
        #[arg(long, help = "Emit machine-readable JSON output")]
        json: bool,
    },

    #[command(about = "Generate a compact AI-ready architecture map on stdout (stack, collapsed tree, optional symbols)")]
    Map {
        #[arg(short, long, default_value = ".", help = "Target directory to scan")]
        dir: String,
        #[arg(long, default_value_t = 4, help = "Maximum directory depth")]
        max_depth: usize,
        #[arg(long, default_value_t = 15, help = "Collapse directories exceeding this number of files or subdirectories")]
        max_entries: usize,
        #[arg(long, help = "Include public symbols and their lines per source file")]
        symbols: bool,
        #[arg(long, default_value_t = 12, help = "Maximum symbols listed per file (0 = no limit)")]
        max_symbols: usize,
        #[arg(long, value_name = "TOKENS", help = "Approximate output size in tokens (estimated as 4 characters per token)")]
        budget: Option<usize>,
        #[arg(long, help = "Skip reading file contents for line statistics (tree only)")]
        no_stats: bool,
        #[arg(short, long, help = "Write output to a file instead of stdout")]
        output: Option<String>,
        #[arg(short, long, help = "Additional ignore glob patterns")]
        ignore: Vec<String>,
        #[arg(short, long, help = "Copy map directly to clipboard")]
        clipboard: bool,
        #[arg(long, alias = "compact", help = "Emit token-minimal AI-friendly output")]
        ai: bool,
        #[arg(long, help = "Emit machine-readable JSON output")]
        json: bool,
    },

    #[command(about = "Run any command and show only what matters: one line on success, filtered errors and a full log on failure")]
    Exec {
        #[arg(long, help = "Force a parser: cargo, go, tsc, eslint, vitest, vite, auto or generic")]
        parser: Option<String>,
        #[arg(long, default_value_t = 60, help = "Maximum output lines for commands without a dedicated parser")]
        max_lines: usize,
        #[arg(long, default_value_t = 20, help = "Maximum number of diagnostic lines displayed")]
        max_errors: usize,
        #[arg(long, help = "Emit machine-readable JSON output")]
        json: bool,
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true, value_name = "COMMAND", help = "Command and arguments, after --")]
        command: Vec<String>,
    },

    #[command(about = "Answer a Claude Code PreToolUse hook read from stdin (see init --hooks)")]
    Hook,

    #[command(about = "Verify local toolchain versions against [toolchain] semver constraints")]
    Doctor {
        #[arg(short, long, default_value = ".", help = "Directory to discover nexenal.toml from")]
        dir: String,
        #[arg(short, long, help = "Explicit path to a nexenal.toml manifest")]
        manifest: Option<String>,
        #[arg(long, alias = "compact", help = "Emit token-minimal AI-friendly output")]
        ai: bool,
        #[arg(long, help = "Emit machine-readable JSON output")]
        json: bool,
    },

    #[command(about = "Scaffold a nexenal.toml manifest by auto-detecting project stacks")]
    Init {
        #[arg(short, long, default_value = ".", help = "Target directory")]
        dir: String,
        #[arg(long, conflicts_with_all = &["extends", "force"], help = "Print a short text to paste into AGENTS.md, without writing any file")]
        agents: bool,
        #[arg(long, conflicts_with_all = &["agents", "extends", "force"], help = "Print the Claude Code settings that route noisy commands through Nexenal, without writing any file")]
        hooks: bool,
        #[arg(long, help = "Inherit rules and tasks from a shared preset manifest")]
        extends: Option<String>,
        #[arg(short, long, help = "Overwrite an existing nexenal.toml")]
        force: bool,
        #[arg(short, long, help = "Suppress non-error output")]
        quiet: bool,
    },

    #[command(about = "Generate a visual directory tree of your project architecture")]
    Tree {
        #[arg(short, long, default_value = ".")]
        dir: String,
        #[arg(short, long)]
        output: Option<String>,
        #[arg(short, long)]
        ignore: Vec<String>,
        #[arg(long, help = "Limit recursion depth")]
        max_depth: Option<usize>,
        #[arg(long, help = "Print tree directly to stdout instead of writing a file")]
        stdout: bool,
        #[arg(short, long)]
        clipboard: bool,
        #[arg(short, long)]
        quiet: bool,
    },

    #[command(about = "Merge all files matching an extension into a single context block")]
    All {
        ext: String,
        #[arg(short, long, default_value = ".")]
        dir: String,
        #[arg(short, long)]
        output: Option<String>,
        #[arg(short, long)]
        ignore: Vec<String>,
        #[arg(long, help = "Print merged output directly to stdout instead of writing a file")]
        stdout: bool,
        #[arg(short, long)]
        clipboard: bool,
        #[arg(short, long)]
        quiet: bool,
    },

    #[command(about = "Perform batch literal or regex string replacements across files")]
    Replace {
        #[arg(short, long, default_value = "*")]
        ext: String,
        #[arg(short, long, default_value = ".")]
        dir: String,
        #[arg(short, long)]
        ignore: Vec<String>,
        #[arg(short = 's', long, conflicts_with_all = &["rule", "find"])]
        ruleset: Option<String>,
        #[arg(long, conflicts_with_all = &["ruleset", "find"])]
        rule: Option<String>,
        #[arg(short, long, requires = "replace", conflicts_with_all = &["ruleset", "rule"])]
        find: Option<String>,
        #[arg(short = 'r', long, requires = "find")]
        replace: Option<String>,
        #[arg(long, help = "Treat --find as a regular expression")]
        regex: bool,
        #[arg(long)]
        dry_run: bool,
        #[arg(short, long)]
        quiet: bool,
    },

    #[command(about = "Remove trailing whitespace and normalize line endings to LF")]
    Trim {
        #[arg(short, long, default_value = "*")]
        ext: String,
        #[arg(short, long, default_value = ".")]
        dir: String,
        #[arg(short, long)]
        ignore: Vec<String>,
        #[arg(long)]
        dry_run: bool,
        #[arg(short, long)]
        quiet: bool,
    },

    #[command(about = "Run a custom workflow or manifest task by name")]
    Run {
        command_name: String,
        #[arg(short, long, default_value = "*")]
        ext: String,
        #[arg(short, long, default_value = ".")]
        dir: String,
        #[arg(short, long)]
        ignore: Vec<String>,
        #[arg(long)]
        dry_run: bool,
        #[arg(short, long)]
        quiet: bool,
        #[arg(long, alias = "compact", help = "AI-compact output when dispatching a manifest task")]
        ai: bool,
        #[arg(long, help = "JSON output when dispatching a manifest task")]
        json: bool,
        #[arg(long, help = "Bypass cache when dispatching a manifest task")]
        no_cache: bool,
    },

    #[command(about = "Clean generated files (tree, all, cache, logs, or *)")]
    Clean {
        target: String,
        #[arg(short, long, default_value = ".")]
        dir: String,
    },

    #[command(about = "Manage persistent global configuration")]
    Config {
        #[command(subcommand)]
        action: ConfigActions,
    },

    #[command(about = "Update Nexenal to the latest release from GitHub")]
    Update,

    #[command(about = "Open the official documentation (README.md)")]
    Docs,

    #[command(about = "Open the software license (LICENSE.md)")]
    License,
}

#[derive(Subcommand)]
pub enum ConfigActions {
    View,
    Edit,
    Ignore { folder: String },
    Unignore { folder: String },
    Reset,
    Update,
}
