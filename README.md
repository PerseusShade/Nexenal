# Nexenal

[![Release](https://img.shields.io/github/v/release/PerseusShade/Nexenal)](https://github.com/PerseusShade/Nexenal/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue)](LICENSE.md)
![Rust](https://img.shields.io/badge/Rust-2024_edition-orange?logo=rust)

**One Rust binary to check, review and explore a repository, with output short enough to read.**

Build tools print hundreds of lines when only three matter. Nexenal runs your tasks in parallel, skips those whose inputs have not changed, and shows one line on success or only the errors on failure. This helps people, and AI coding agents that pay for every line they read.

It works with Rust, Go, TypeScript/React, Python and static web projects, on Windows, Linux and macOS.

---

## At a Glance

What changed in two files since `v2.1.0`, by function instead of by line:

```text
$ nexenal diff --ai --symbols --base v2.1.0 src/cache.rs src/git.rs
DIFF [2 file(s), +134 -100]
  M src/cache.rs (+23 -24)
    + ensure_cache_dir:39-48
    ~ CACHE_SCHEMA_VERSION:13
    ~ TaskCache::save:66-81
    ~ compute_task_fingerprint:124-197
    ...
```

The task graph of this repository:

```text
$ nexenal check --graph
DAG (5 task(s), 3 stage(s)):
  Stage 0:
    - doctor [builtin:doctor]
    - purge [builtin:purge]
  Stage 1:
    - audit [builtin:audit] <- [purge]
  Stage 2:
    - clippy [cached] <- [audit]
    - test [cached] <- [audit]
```

---

## Installation

**Prebuilt binary:** download the archive for your system from the [latest release](https://github.com/PerseusShade/Nexenal/releases/latest) (Windows x64, Linux x64, macOS Apple Silicon), extract it and put `nexenal` in your `PATH`.

**From source**, with Rust 1.85 or later:

```bash
cargo install --git https://github.com/PerseusShade/Nexenal
```

On Debian or Ubuntu, building needs the clipboard libraries first:

```bash
sudo apt-get install -y libxcb1-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev
```

Later, `nexenal update` installs the newest release.

---

## Highlights

- **Parallel DAG Task Runner (`nexenal check`)** - Topological dependency scheduling (`depends_on`) with cycle detection, multi-threaded execution across independent branches, `--since <ref>` affected-only filtering, and `--graph` / `--mermaid` visualization.
- **BLAKE3 Content-Addressed Cache** - Hashes task definitions, upstream dependency digests, and globbed `inputs` in parallel via Rayon + BLAKE3 (`.nexenal/cache.json`), verifying declared `outputs` before returning `CACHED` in milliseconds.
- **Token-Minimal Git Diff (`nexenal diff`)** - Strips lockfiles, build artifacts and ignored paths, includes new files, and shares `--max-lines` or `--budget` between files. Every cut file is marked and the exact command to see the rest is printed. `--symbols` lists changed functions via `tree-sitter` (Rust, Go, TypeScript, JavaScript, Python, Markdown) instead of the patch.
- **Any Command, Compacted (`nexenal exec`)** - Runs a command without a manifest, keeps its exit code, prints one line on success or the filtered errors on failure, and saves the full output to a log. A Claude Code hook can apply it automatically.
- **AI-First Output Mode (`--ai` / `--compact` & `--json`)** - Built-in ANSI stripping, Turborepo prefix stripping, and diagnostic extractors for `tsc`, `eslint`, `vitest`, `vite`/`pnpm`, `cargo`, and `go`:
  - **1 line on success**: `OK [purge, audit, build-web(cached), test-go] (0.42s)`
  - **Filtered errors only on failure**, capped via `--max-errors` so one syntax error never floods an agent context window.
- **Lexer-Aware Static Auditor (`nexenal audit`)** - Zero-LLM-token enforcement of repository conventions configured declaratively in `nexenal.toml`:
  - `no_comments`: real language-aware scanner (Rust lifetimes & raw strings, JS/TS regex & template literals, Go backticks, CSS, HTML/SVG, Python triple quotes, SQL) with configurable directive `allow_prefixes`.
  - `forbid`: compiled regex/literal pattern guards with `include`/`exclude` globs.
  - `json_parity`: recursive key parity check across i18n locale files (`en.json`, `fr.json`, ...) with optional `no_empty`.
  - `indent`: `spaces` (configurable width) or `tabs` enforcement.
  - `require_files` & `max_file_lines`.
- **Composable Presets (`extends`)** - Share a single compliance preset across 10+ repositories (`extends = "../Shared/nexenal.preset.toml"`) with recursive deep merge and cycle detection.
- **Compact Architecture Map (`nexenal map`)** - Prints stack detection, collapsed directory tree for dense folders, and optional public `--symbols` with their line numbers (via `tree-sitter`) directly to stdout for instant cold-start orientation.
- **Declarative Toolchain Checker (`nexenal doctor`)** - Validates `[toolchain]` SemVer constraints (`>=`, `^`, `~`, compound ranges) in parallel on Windows, Linux, and macOS.
- **Everyday Utilities** - `init`, `tree`, `all`, `replace` (literal & `--regex`), `trim` (trailing spaces + LF normalization), `run` / shorthand workflows (`nexenal purge`), `clean`, `config`, `update`.

---

## Quick Start

### 1. Initialize a project manifest

```bash
nexenal init
```

Auto-detects Rust, Go, and Node/pnpm/Vite stacks and scaffolds `nexenal.toml`. To inherit from a shared preset:

```bash
nexenal init --extends ../Shared/nexenal.preset.toml
```

### 2. Example `nexenal.toml`

```toml
extends = "../Shared/nexenal.preset.toml"

[project]
name = "my-service"

[toolchain]
go = ">=1.23"
node = ">=22.0"
pnpm = ">=9.0"

[audit.no_comments]
enabled = true
allow_prefixes = ["//go:", "#!"]

[[audit.forbid]]
id = "no-native-select"
pattern = "<select\\b"
regex = true
include = ["web/src/**/*.tsx"]
message = "Use CustomSelect instead of native <select>"

[[audit.json_parity]]
id = "i18n-locales"
files = ["web/src/i18n/locales/*.json"]
no_empty = true

[tasks.purge]
builtin = "purge"

[tasks.audit]
builtin = "audit"
depends_on = ["purge"]
inputs = ["web/src/**", "internal/**", "nexenal.toml"]

[tasks.build-web]
cwd = "web"
cmd = "pnpm run build"
inputs = ["web/src/**", "web/public/**", "web/package.json", "web/index.html"]
outputs = ["web/dist/index.html"]
depends_on = ["audit"]
parser = "vite"

[tasks.test-go]
cmd = "go test ./..."
inputs = ["go.mod", "cmd/**", "internal/**"]
depends_on = ["audit"]
parser = "go"
```

### 3. Run everything in one command

```bash
# Human summary
nexenal check

# AI / agent compact mode (1 line if green, filtered diagnostics on failure)
nexenal check --ai

# Machine-readable JSON for CI or tooling
nexenal check --json

# Run only tasks impacted by git changes since main
nexenal check --since main --ai

# Inspect the resolved task DAG (ASCII or Mermaid)
nexenal check --graph
nexenal check --mermaid

# Token-minimal git diff excluding lockfiles and ignored paths
nexenal diff --ai
nexenal diff --staged --stat

# Run specific tasks only, bypassing cache
nexenal check build-web test-go --no-cache
```

---

## Orienting & Reviewing Faster

```bash
# 1. Cold-start orientation: public symbols and their lines for the whole project
nexenal map --ai --symbols

# 2. What changed? Functions only, then the patch of one file
nexenal diff --ai --symbols --base main
nexenal diff --ai --base main src/worker.rs
```

- `--budget <tokens>` (on `map` and `diff`) is an estimate: 4 characters per token.
- `nexenal init --agents` prints a short text to paste into your `AGENTS.md` so that agents use `map`, `check`, `exec` and `diff`.

---

## Running Any Command

```bash
nexenal exec -- cargo test
nexenal exec -- pnpm run build
```

- The command runs directly, without a shell, so pipes and redirections are not interpreted. The exit code is the one of the command.
- Known tools (`cargo`, `go`, `tsc`, `eslint`, `vitest`) are reduced to their errors and warnings. Other commands show their first and last lines (`--max-lines`).
- When something is left out, or on failure, the full output is saved in `.nexenal/logs/` and its path is printed. The last 20 logs are kept. Without a `nexenal.toml`, they go to the temporary folder of the system. `check` does the same for each failed task.

### Claude Code hook

`nexenal init --hooks` prints the settings to merge into `.claude/settings.json`. `nexenal` must be in the `PATH`. The hook runs `cargo`, `go`, `tsc`, `eslint`, `vitest` and `npm`/`pnpm`/`yarn` checks through `nexenal exec`, including inside `a && b; c` chains. Other commands, other pipes, redirections and verbose flags are left unchanged. A final `| tail` or `| head` is dropped, since the output is already short.

The hook never grants a permission. A rewritten command goes through your usual rules, for example `Bash(nexenal exec -- cargo *)`.

---

## What Invalidates the Cache

- A task is `CACHED` when its definition, its dependencies and every file matched by `inputs` are unchanged.
- `inputs` ignores the global and project `ignore` lists, so a lockfile, an SVG or a `config.json` counts when a pattern matches it.
- Files excluded by `.gitignore` only count when they are named without a wildcard. `.git`, `.nexenal`, `node_modules`, `target` and `__pycache__` directories are skipped unless a pattern names them.
- A task whose `inputs` match no file always runs.
- The `audit` builtin also depends on the resolved rules, including those from `extends`. The `doctor` builtin is never cached.

---

## Commands Reference

| Command | Description |
| :--- | :--- |
| `nexenal check [tasks...]` | Run manifest tasks via parallel DAG + BLAKE3 cache (`--since`, `--graph`, `--mermaid`, `--ai`, `--json`, `--no-cache`, `-j`, `--fail-fast`, `--max-errors`) |
| `nexenal diff [paths...]` | Filtered, token-minimal git diff excluding lockfiles & ignored paths (`--staged`, `--base`, `--stat`, `--symbols`, `--max-lines`, `--budget`, `--ai`, `--json`) |
| `nexenal audit` | Execute static compliance rules from `nexenal.toml` (`--since`, `--staged`, `--ai`, `--json`, `--max-errors`) |
| `nexenal map` | Print compact architecture map to stdout (`--max-depth`, `--max-entries`, `--symbols`, `--max-symbols`, `--budget`, `--no-stats`, `--ai`, `--json`, `-c`, `-o`) |
| `nexenal exec -- <command>` | Run any command and show only what matters, with the full output in a log (`--parser`, `--max-lines`, `--max-errors`, `--json`) |
| `nexenal hook` | Answer a Claude Code `PreToolUse` hook read from stdin (see `init --hooks`) |
| `nexenal doctor` | Verify local tools against `[toolchain]` SemVer constraints (`--ai`, `--json`) |
| `nexenal init` | Auto-detect stacks and scaffold `nexenal.toml` (`--extends`, `--force`), or print agent instructions (`--agents`) or Claude Code settings (`--hooks`) |
| `nexenal purge` | Built-in shorthand workflow: clean typographic characters + normalize whitespace/LF |
| `nexenal replace` | Batch literal or `--regex` replacements (`-s ruleset`, `--rule`, `-f`/`-r`, `--dry-run`) |
| `nexenal trim` | Remove trailing whitespace and normalize CRLF to LF (`--dry-run`) |
| `nexenal tree` | Generate visual project tree (`--stdout`, `--max-depth`, `-c`, `-o`) |
| `nexenal all <ext>` | Merge files by extension for full context snapshots (`--stdout`, `-c`, `-o`) |
| `nexenal run <name>` | Run a custom workflow from config or a named manifest task |
| `nexenal clean <target>` | Remove generated artifacts (`tree`, `all`, `cache`, `logs`, or `*`) |
| `nexenal config <action>` | Manage global `config.json` (`view`, `edit`, `ignore`, `unignore`, `reset`, `update`) |
| `nexenal update` | Self-update from GitHub Releases |
| `nexenal docs` / `nexenal license` | Open the `README.md` or `LICENSE.md` placed next to the executable |

---

## Architecture

```text
src/
├── lib.rs            # Library surface for integration tests
├── main.rs           # CLI entrypoint with proper process exit codes
├── cli.rs            # Clap command definitions
├── config.rs         # Global config.json (ignore lists, rulesets, workflows)
├── manifest.rs       # nexenal.toml discovery, recursive extends merger, cycle detection
├── dag.rs            # Topological planner, --since affected selector, graph renderers, parallel scheduler
├── git.rs            # Git invocation, changed-file discovery and blob reading
├── symbols.rs        # tree-sitter symbol extraction and Markdown sections
├── budget.rs         # Token estimate and fair sharing of output between files
├── logs.rs           # Full command output kept in .nexenal/logs
├── cache.rs          # Parallel BLAKE3 fingerprinting and atomic cache persistence
├── parsers.rs        # ANSI stripping and tsc / eslint / vitest / vite / cargo / go diagnostic extractors
├── matcher.rs        # WalkDir + GlobSet ignore engine and deterministic glob expansion
├── output.rs         # Human, AI-compact, and JSON renderers
├── updater.rs        # Self-update, clipboard, and opening the docs and license
└── commands/
    ├── check.rs      # Cached DAG task execution engine
    ├── diff.rs       # Ignore-aware, token-minimal git diff reporter
    ├── audit/
    │   ├── mod.rs    # Audit runner and report formatters
    │   ├── comments.rs # Multi-language comment lexer
    │   └── rules.rs  # Forbid, JSON parity, indent, and max-line rules
    ├── map.rs        # Stack detector, collapsed tree, and symbol listing
    ├── exec.rs       # Any command, compacted
    ├── hook.rs       # Claude Code PreToolUse hook for noisy shell commands
    ├── doctor.rs     # Parallel SemVer constraint checker
    ├── init.rs       # Stack-aware manifest scaffolder
    └── ...           # replace, trim, tree, all, custom, clean
```

---

## Building & Testing

```bash
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release
```

## License

MIT - see [LICENSE.md](LICENSE.md).
