# Nexenal - Agent Guide

Rust CLI (edition 2024, single crate) that reduces the text an AI agent has to read: task runner with cache, static audit, compact diff and map. Usage and architecture are in `README.md`. Open it only when the task needs it.

## Validate

| When | Command |
| :--- | :--- |
| While iterating | `cargo run -q -- exec -- cargo test --target-dir target/check <test_name>` |
| Before finishing | `cargo run -q -- check --ai` |

- `check` runs `purge` first, which rewrites files in place (trailing spaces, LF, typographic characters).
- `nexenal` in the PATH is the installed release, not your changes. Use `cargo run -q -- <args>` to run the current code.

## Orient fast

- Find code with `cargo run -q -- map --ai --symbols`.
- Review changes with `cargo run -q -- diff --ai` (or `--symbols`).

## Rules

- No comments in `.rs` files and 4-space indentation. `check` enforces both. Put sample outputs in `tests/fixtures/`.
- Tests go in `tests/`, not in `src/`. A bug fix comes with a test that fails without it.
- Reporting commands support human, `--ai` and `--json` output through `OutputMode`.
- `--ai` output is the product: one line on success, only actionable lines on failure.
- Never drop information silently. Say what is missing and give the exact command to get it. A failed subprocess is an error, not an empty result.
- Never report success without proof. A false `OK` or a stale `(cached)` is worse than a slow run.
- Output is deterministic: sort anything that comes from parallel work or a hash map.
- Code must work on Windows, Linux and macOS. Print paths with `/` using `normalize_rel_path`.
- Update `README.md` when a command, flag or manifest key changes.
- Do not bump the version, tag or push unless asked. Pushing a `v*` tag publishes a release.

## Changes that touch several places

- **New command:** `src/cli.rs`, `src/commands/mod.rs`, the `match` in `src/main.rs`, and the `native_commands` list in `src/main.rs`. If the list is missed, a workflow or task with the same name hides the command.
- **New flag on `replace`, `trim`, `tree` or `all`:** also update `src/commands/custom.rs`, which destructures these commands.
- **New manifest key:** the struct and `merge_manifests` in `src/manifest.rs`. If it changes a task result, also add it to `compute_task_fingerprint` in `src/cache.rs`.
- **New language:** `Lang` and a method of `Walker` in `src/symbols.rs`.
- **New parser:** `ParserKind`, `from_str_or_cmd`, `extract_diagnostics`, `success_summary` and, if relevant, `parse_auto` in `src/parsers.rs`, plus `is_noisy_command` in `src/commands/hook.rs`. Test it with real output from a current version of the tool.
- **Default config:** `assets/config.json` is embedded at build time, but a `config.json` next to the executable takes priority.
- **Version bump:** `Cargo.toml`, `Cargo.lock` and `scripts/nexenal.iss`.
