# Nexenal v2

A fast, zero-bloat Rust CLI that combines a **parallel DAG task runner**, a **BLAKE3 content-addressed cache**, a **lexer-aware static compliance auditor**, a **declarative toolchain validator**, and **AI-first token-minimal reporting** in a single cross-platform binary.

Built for polyglot repositories (Rust, Go, TypeScript/React, Python, static web) and agentic workflows where noisy logs and repetitive tooling checks waste both time and LLM context tokens.

---

## Highlights

- **Parallel DAG Task Runner (`nexenal check`)** - Topological dependency scheduling (`depends_on`) with cycle detection, multi-threaded execution across independent branches, `--since <ref>` affected-only filtering, and `--graph` / `--mermaid` visualization.
- **BLAKE3 Content-Addressed Cache** - Hashes task definitions, upstream dependency digests, and globbed `inputs` in parallel via Rayon + BLAKE3 (`.nexenal/cache.json`), verifying declared `outputs` before returning `CACHED` in milliseconds.
- **Token-Minimal Git Diff (`nexenal diff`)** - Automatically strips lockfiles, build artifacts, binaries, and ignored paths, compacts unified diff boilerplate, and caps output via `--max-lines` (`--ai`, `--stat`, `--staged`, `--base`, `--json`).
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
- **Compact Architecture Map (`nexenal map`)** - Prints stack detection, collapsed directory tree for dense folders, and optional top-level `--symbols` directly to stdout for instant cold-start orientation.
- **Declarative Toolchain Checker (`nexenal doctor`)** - Validates `[toolchain]` SemVer constraints (`>=`, `^`, `~`, compound ranges) in parallel on Windows, Linux, and macOS.
- **Full v1 Arsenal Included** - `init`, `tree`, `all`, `replace` (literal & `--regex`), `trim` (trailing spaces + LF normalization), `run` / shorthand workflows (`nexenal purge`), `clean`, `config`, `update`.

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

## Commands Reference

| Command | Description |
| :--- | :--- |
| `nexenal check [tasks...]` | Run manifest tasks via parallel DAG + BLAKE3 cache (`--since`, `--graph`, `--mermaid`, `--ai`, `--json`, `--no-cache`, `-j`, `--fail-fast`, `--max-errors`) |
| `nexenal diff` | Filtered, token-minimal git diff excluding lockfiles & ignored paths (`--staged`, `--base`, `--stat`, `--max-lines`, `--ai`, `--json`) |
| `nexenal audit` | Execute static compliance rules from `nexenal.toml` (`--since`, `--staged`, `--ai`, `--json`, `--max-errors`) |
| `nexenal map` | Print compact architecture map to stdout (`--max-depth`, `--max-entries`, `--symbols`, `--no-stats`, `--ai`, `--json`, `-c`, `-o`) |
| `nexenal doctor` | Verify local tools against `[toolchain]` SemVer constraints (`--ai`, `--json`) |
| `nexenal init` | Auto-detect stacks and scaffold `nexenal.toml` (`--extends`, `--force`) |
| `nexenal purge` | Built-in shorthand workflow: clean typographic characters + normalize whitespace/LF |
| `nexenal replace` | Batch literal or `--regex` replacements (`-s ruleset`, `--rule`, `-f`/`-r`, `--dry-run`) |
| `nexenal trim` | Remove trailing whitespace and normalize CRLF to LF (`--dry-run`) |
| `nexenal tree` | Generate visual project tree (`--stdout`, `--max-depth`, `-c`, `-o`) |
| `nexenal all <ext>` | Merge files by extension for full context snapshots (`--stdout`, `-c`, `-o`) |
| `nexenal run <name>` | Run a custom workflow from config or a named manifest task |
| `nexenal clean <target>` | Remove generated artifacts (`tree`, `all`, `cache`, or `*`) |
| `nexenal config <action>` | Manage global `config.json` (`view`, `edit`, `ignore`, `unignore`, `reset`, `update`) |
| `nexenal update` | Self-update from GitHub Releases |

---

## Architecture

```text
src/
├── lib.rs            # Library surface for integration tests
├── main.rs           # CLI entrypoint with proper process exit codes
├── cli.rs            # Clap command definitions
├── manifest.rs       # nexenal.toml discovery, recursive extends merger, cycle detection
├── dag.rs            # Topological planner, --since affected selector, graph renderers, parallel scheduler
├── git.rs            # Git prefix and changed-file discovery helpers
├── cache.rs          # Parallel BLAKE3 fingerprinting and atomic cache persistence
├── parsers.rs        # ANSI stripping and tsc / vite / cargo / go diagnostic extractors
├── matcher.rs        # WalkDir + GlobSet ignore engine and deterministic glob expansion
├── output.rs         # Human, AI-compact, and JSON renderers
└── commands/
    ├── check.rs      # Cached DAG task execution engine
    ├── diff.rs       # Ignore-aware, token-minimal git diff reporter
    ├── audit/
    │   ├── mod.rs    # Audit runner and report formatters
    │   ├── comments.rs # Multi-language comment lexer
    │   └── rules.rs  # Forbid, JSON parity, indent, and max-line rules
    ├── map.rs        # Stack detector, collapsed tree, and symbol extractor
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
