use crate::output::{Diagnostic, strip_ansi};
use regex::Regex;
use std::collections::HashSet;
use std::sync::OnceLock;

const MAX_FAILURE_LINES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParserKind {
    Auto,
    Tsc,
    Vite,
    Eslint,
    Vitest,
    Cargo,
    Go,
    Generic,
}

impl ParserKind {
    pub fn from_str_or_cmd(declared: Option<&str>, cmd: Option<&str>) -> Self {
        if let Some(raw) = declared {
            match raw.trim().to_ascii_lowercase().as_str() {
                "auto" | "turbo" => return Self::Auto,
                "tsc" | "typescript" => return Self::Tsc,
                "eslint" => return Self::Eslint,
                "vitest" => return Self::Vitest,
                "vite" | "pnpm" | "npm" => return Self::Vite,
                "cargo" | "rust" | "rustc" | "clippy" => return Self::Cargo,
                "go" | "golang" => return Self::Go,
                "generic" => return Self::Generic,
                _ => {}
            }
        }

        if let Some(c) = cmd {
            let lower = c.to_ascii_lowercase();
            if lower.contains("turbo") {
                return Self::Auto;
            }
            if lower.contains("tsc") {
                return Self::Tsc;
            }
            if lower.contains("vitest") {
                return Self::Vitest;
            }
            if lower.contains("eslint") {
                return Self::Eslint;
            }
            if lower.contains("cargo") || lower.contains("rustc") {
                return Self::Cargo;
            }
            if lower.starts_with("go ") || lower.contains(" go ") || lower.contains("&& go ") {
                return Self::Go;
            }
            if lower.contains("vite") || lower.contains("pnpm") || lower.contains("npm") {
                return Self::Vite;
            }
        }

        Self::Generic
    }
}

pub fn strip_turbo_prefix(line: &str) -> &str {
    static TURBO_PREFIX_RE: OnceLock<Regex> = OnceLock::new();
    let re = TURBO_PREFIX_RE.get_or_init(|| {
        Regex::new(r"^(?:@[a-zA-Z0-9._-]+/[a-zA-Z0-9._-]+|[a-zA-Z0-9][a-zA-Z0-9._-]*):[a-zA-Z][a-zA-Z0-9._:-]*:(?: |$)").unwrap()
    });
    if let Some(m) = re.find(line) {
        &line[m.end()..]
    } else {
        line
    }
}

fn preprocess_output(raw_output: &str) -> String {
    let clean = strip_ansi(raw_output);
    let mut out = String::with_capacity(clean.len());
    for (idx, line) in clean.lines().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(strip_turbo_prefix(line));
    }
    out
}

pub fn extract_diagnostics(kind: ParserKind, raw_output: &str, exit_code: i32) -> Vec<Diagnostic> {
    let clean = preprocess_output(raw_output);
    let mut diags = match kind {
        ParserKind::Auto => parse_auto(&clean),
        ParserKind::Tsc => parse_tsc(&clean),
        ParserKind::Eslint => parse_eslint(&clean),
        ParserKind::Vitest => parse_vitest(&clean),
        ParserKind::Cargo => parse_cargo(&clean),
        ParserKind::Go => parse_go(&clean),
        ParserKind::Vite => parse_vite(&clean),
        ParserKind::Generic => parse_generic(&clean),
    };

    if diags.is_empty() && exit_code != 0 {
        diags = parse_generic(&clean);
    }

    if diags.is_empty() && exit_code != 0 {
        let tail: Vec<Diagnostic> = clean
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .rev()
            .take(10)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(Diagnostic::message_only)
            .collect();
        if tail.is_empty() {
            diags.push(Diagnostic::message_only(format!(
                "Command exited with status {}",
                exit_code
            )));
        } else {
            diags = tail;
        }
    }

    dedupe_diagnostics(diags)
}

fn dedupe_diagnostics(items: Vec<Diagnostic>) -> Vec<Diagnostic> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(items.len());
    for d in items {
        let key = d.format_compact();
        if seen.insert(key) {
            out.push(d);
        }
    }
    out
}

fn parse_auto(text: &str) -> Vec<Diagnostic> {
    let mut out = parse_tsc(text);
    out.extend(parse_eslint(text));
    out.extend(parse_vitest(text));
    if out.is_empty() {
        out.extend(parse_vite(text));
    }
    if out.is_empty() {
        out.extend(parse_cargo(text));
        out.extend(parse_go(text));
    }
    out
}

fn parse_tsc(text: &str) -> Vec<Diagnostic> {
    static PAREN_RE: OnceLock<Regex> = OnceLock::new();
    static COLON_RE: OnceLock<Regex> = OnceLock::new();

    let paren_re = PAREN_RE.get_or_init(|| {
        Regex::new(r"^(.+?)\((\d+),(\d+)\):\s+(error|warning)\s+(TS\d+):\s+(.+)$").unwrap()
    });
    let colon_re = COLON_RE.get_or_init(|| {
        Regex::new(r"^(.+?):(\d+):(\d+)\s+-\s+(error|warning)\s+(TS\d+):\s+(.+)$").unwrap()
    });

    let mut out = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if let Some(caps) = paren_re.captures(line).or_else(|| colon_re.captures(line)) {
            out.push(Diagnostic {
                file: Some(caps[1].replace('\\', "/")),
                line: caps[2].parse().ok(),
                column: caps[3].parse().ok(),
                code: Some(caps[5].to_string()),
                message: caps[6].trim().to_string(),
            });
        }
    }
    out
}

fn is_eslint_file_header(line: &str) -> bool {
    if line.is_empty()
        || line.starts_with(char::is_whitespace)
        || line.starts_with('✖')
        || line.starts_with('×')
        || line.starts_with("Oops!")
        || line.starts_with("ESLint")
    {
        return false;
    }
    let trimmed = line.trim();
    if trimmed.contains("  ") || trimmed.ends_with(':') {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    let known_ext = [
        ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".mts", ".cts", ".vue", ".svelte", ".astro",
        ".json", ".css", ".scss", ".html", ".md", ".mdx",
    ];
    known_ext.iter().any(|ext| lower.ends_with(ext))
}

fn parse_eslint(text: &str) -> Vec<Diagnostic> {
    static STYLISH_RE: OnceLock<Regex> = OnceLock::new();
    static UNIX_RE: OnceLock<Regex> = OnceLock::new();
    static COMPACT_RE: OnceLock<Regex> = OnceLock::new();

    let stylish_re = STYLISH_RE.get_or_init(|| {
        Regex::new(r"^\s+(\d+):(\d+)\s+(error|warning)\s+(.+?)(?:\s{2,}([a-zA-Z0-9_@/-]+))?\s*$")
            .unwrap()
    });
    let unix_re = UNIX_RE.get_or_init(|| {
        Regex::new(r"^(.+?):(\d+):(\d+):\s+(.+?)\s+\[(Error|Warning)(?:/([^\]]+))?\]\s*$").unwrap()
    });
    let compact_re = COMPACT_RE.get_or_init(|| {
        Regex::new(
            r"^(.+?):\s+line\s+(\d+),\s+col\s+(\d+),\s+(Error|Warning)\s+-\s+(.+?)(?:\s+\(([^)]+)\))?\s*$",
        )
        .unwrap()
    });

    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut current_file: Option<String> = None;

    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            current_file = None;
            continue;
        }

        if let Some(caps) = unix_re.captures(trimmed) {
            let severity = caps[5].to_ascii_lowercase();
            let diag = Diagnostic {
                file: Some(caps[1].replace('\\', "/")),
                line: caps[2].parse().ok(),
                column: caps[3].parse().ok(),
                code: caps
                    .get(6)
                    .map(|m| m.as_str().to_string())
                    .or_else(|| Some(severity.clone())),
                message: caps[4].trim().to_string(),
            };
            if severity == "error" {
                errors.push(diag);
            } else {
                warnings.push(diag);
            }
            continue;
        }

        if let Some(caps) = compact_re.captures(trimmed) {
            let severity = caps[4].to_ascii_lowercase();
            let diag = Diagnostic {
                file: Some(caps[1].replace('\\', "/")),
                line: caps[2].parse().ok(),
                column: caps[3].parse().ok(),
                code: caps
                    .get(6)
                    .map(|m| m.as_str().to_string())
                    .or_else(|| Some(severity.clone())),
                message: caps[5].trim().to_string(),
            };
            if severity == "error" {
                errors.push(diag);
            } else {
                warnings.push(diag);
            }
            continue;
        }

        if let Some(ref file) = current_file
            && let Some(caps) = stylish_re.captures(raw_line)
        {
            let severity = caps[3].to_ascii_lowercase();
            let diag = Diagnostic {
                file: Some(file.clone()),
                line: caps[1].parse().ok(),
                column: caps[2].parse().ok(),
                code: caps
                    .get(5)
                    .map(|m| m.as_str().to_string())
                    .or_else(|| Some(severity.clone())),
                message: caps[4].trim().to_string(),
            };
            if severity == "error" {
                errors.push(diag);
            } else {
                warnings.push(diag);
            }
            continue;
        }

        if is_eslint_file_header(raw_line) {
            current_file = Some(trimmed.replace('\\', "/"));
        }
    }

    errors.extend(warnings);
    errors
}

fn parse_vitest(text: &str) -> Vec<Diagnostic> {
    static FAIL_RE: OnceLock<Regex> = OnceLock::new();
    static ERR_RE: OnceLock<Regex> = OnceLock::new();
    static ARROW_LOC_RE: OnceLock<Regex> = OnceLock::new();
    static AT_LOC_RE: OnceLock<Regex> = OnceLock::new();
    static CROSS_RE: OnceLock<Regex> = OnceLock::new();

    let fail_re = FAIL_RE.get_or_init(|| {
        Regex::new(r"^\s*FAIL\s+(.+?)\s*$").unwrap()
    });
    let err_re = ERR_RE.get_or_init(|| {
        Regex::new(r"^((?:[A-Za-z]+)?Error|Unhandled\s+\w+|FAIL):\s+(.+)$").unwrap()
    });
    let arrow_loc_re = ARROW_LOC_RE.get_or_init(|| {
        Regex::new(
            r"^\s*[❯>]\s+(?:.+?\s+)?([^\s()]+?\.(?:ts|tsx|js|jsx|mjs|cjs|mts|cts)):(\d+):(\d+)\s*$",
        )
        .unwrap()
    });
    let at_loc_re = AT_LOC_RE.get_or_init(|| {
        Regex::new(
            r"^\s*at\s+(?:.+?\s+\()?([^\s()]+?\.(?:ts|tsx|js|jsx|mjs|cjs|mts|cts)):(\d+):(\d+)\)?\s*$",
        )
        .unwrap()
    });
    let cross_re = CROSS_RE.get_or_init(|| {
        Regex::new(r"^\s*[×✕]\s+(.+?)(?:\s+\(\d+\s*m?s\))?\s*$").unwrap()
    });

    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut cross_fallbacks = Vec::new();
    let mut i = 0usize;

    while i < lines.len() {
        let trimmed = lines[i].trim();

        if let Some(caps) = fail_re.captures(lines[i]) {
            let header = caps[1].trim();
            let (raw_file, test_path) = if let Some((f, rest)) = header.split_once(" > ") {
                (f.trim(), Some(rest.trim().to_string()))
            } else if let Some((f, _)) = header.split_once(" [") {
                (f.trim(), None)
            } else {
                (header, None)
            };

            let fallback_file = raw_file.replace('\\', "/");
            let mut err_msg: Option<String> = None;
            let mut loc_file: Option<String> = None;
            let mut loc_line: Option<usize> = None;
            let mut loc_col: Option<usize> = None;

            let mut j = i + 1;
            while j < lines.len() {
                let next_trimmed = lines[j].trim();
                if fail_re.is_match(lines[j])
                    || next_trimmed.starts_with("Test Files")
                    || next_trimmed.starts_with("⎯⎯⎯")
                {
                    break;
                }

                if err_msg.is_none()
                    && let Some(ecaps) = err_re.captures(next_trimmed)
                {
                    let kind = ecaps[1].trim();
                    let detail = ecaps[2]
                        .split(" // ")
                        .next()
                        .unwrap_or(&ecaps[2])
                        .trim();
                    err_msg = Some(format!("{}: {}", kind, detail));
                }

                if loc_file.is_none()
                    && let Some(lcaps) = arrow_loc_re
                        .captures(lines[j])
                        .or_else(|| at_loc_re.captures(lines[j]))
                {
                    loc_file = Some(lcaps[1].replace('\\', "/"));
                    loc_line = lcaps[2].parse().ok();
                    loc_col = lcaps[3].parse().ok();
                }

                j += 1;
            }

            let message = match (test_path, err_msg) {
                (Some(tp), Some(em)) => format!("{} - {}", tp, em),
                (Some(tp), None) => format!("FAIL {}", tp),
                (None, Some(em)) => em,
                (None, None) => format!("FAIL {}", fallback_file),
            };

            out.push(Diagnostic {
                file: loc_file.or(Some(fallback_file)),
                line: loc_line,
                column: loc_col,
                code: Some("vitest".to_string()),
                message,
            });

            i = j;
            continue;
        }

        if (trimmed.starts_with('×') || trimmed.starts_with('✕'))
            && let Some(caps) = cross_re.captures(lines[i])
        {
            cross_fallbacks.push(Diagnostic {
                file: None,
                line: None,
                column: None,
                code: Some("vitest".to_string()),
                message: format!("FAIL {}", caps[1].trim()),
            });
        }

        i += 1;
    }

    if out.is_empty() {
        cross_fallbacks
    } else {
        out
    }
}

fn rustc_diagnostic(
    lines: &[&str],
    start: usize,
    code: Option<String>,
    title: String,
) -> Diagnostic {
    static LOC_RE: OnceLock<Regex> = OnceLock::new();
    static LABEL_RE: OnceLock<Regex> = OnceLock::new();
    let loc_re =
        LOC_RE.get_or_init(|| Regex::new(r"^\s*-->\s+(.+?):(\d+):(\d+)\s*$").unwrap());
    let label_re = LABEL_RE
        .get_or_init(|| Regex::new(r"^\s*\|.*?[\^-]\s+([A-Za-z`'&].*?)\s*$").unwrap());

    let mut location: Option<(String, Option<usize>, Option<usize>)> = None;
    let mut details: Vec<String> = Vec::new();
    for line in lines.iter().skip(start + 1) {
        let text = line.trim();
        if text.is_empty() || text.starts_with("error") || text.starts_with("warning") {
            break;
        }
        let detail = if let Some(loc) = loc_re.captures(line) {
            location.get_or_insert_with(|| {
                (
                    loc[1].replace('\\', "/"),
                    loc[2].parse().ok(),
                    loc[3].parse().ok(),
                )
            });
            continue;
        } else if let Some(label) = label_re.captures(line) {
            label[1].to_string()
        } else if text.starts_with("help: ") {
            text.to_string()
        } else if let Some(note) = text.strip_prefix("= ") {
            if note.starts_with("note: `#[") || note.contains("rust-lang.github.io") {
                continue;
            }
            note.to_string()
        } else {
            continue;
        };
        if details.len() < MAX_FAILURE_LINES && !details.contains(&detail) {
            details.push(detail);
        }
    }

    let (file, line, column) = match location {
        Some((file, line, column)) => (Some(file), line, column),
        None => (None, None, None),
    };
    Diagnostic {
        file,
        line,
        column,
        code,
        message: if details.is_empty() {
            title
        } else {
            format!("{} ({})", title, details.join("; "))
        },
    }
}

pub fn cargo_warnings(raw_output: &str) -> Vec<Diagnostic> {
    let clean = strip_ansi(raw_output);
    let lines: Vec<&str> = clean.lines().collect();
    let found = lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| {
            let title = line.strip_prefix("warning: ")?;
            let is_summary = title.contains(" generated ") && title.contains(" warning");
            (!is_summary).then(|| {
                rustc_diagnostic(&lines, index, Some("warning".to_string()), title.to_string())
            })
        })
        .collect();
    dedupe_diagnostics(found)
}

pub fn success_diagnostics(kind: ParserKind, raw_output: &str) -> Vec<Diagnostic> {
    match kind {
        ParserKind::Cargo => cargo_warnings(raw_output),
        ParserKind::Eslint | ParserKind::Auto => {
            dedupe_diagnostics(parse_eslint(&preprocess_output(raw_output)))
        }
        _ => Vec::new(),
    }
}

pub fn success_summary(kind: ParserKind, raw_output: &str) -> Option<String> {
    static CARGO_RE: OnceLock<Regex> = OnceLock::new();
    let clean = preprocess_output(raw_output);
    match kind {
        ParserKind::Cargo => {
            let re = CARGO_RE.get_or_init(|| {
                Regex::new(
                    r"^test result: \w+\. (\d+) passed; \d+ failed; (\d+) ignored; \d+ measured; (\d+) filtered out",
                )
                .unwrap()
            });
            let mut totals = [0usize; 3];
            let mut found = false;
            for caps in clean.lines().filter_map(|l| re.captures(l.trim())) {
                found = true;
                for (index, total) in totals.iter_mut().enumerate() {
                    *total += caps[index + 1].parse().unwrap_or(0);
                }
            }
            let [passed, ignored, filtered] = totals;
            found.then(|| {
                format!(
                    "{} passed, {} ignored, {} filtered out",
                    passed, ignored, filtered
                )
            })
        }
        ParserKind::Go => {
            let count = |test: &dyn Fn(&str) -> bool| clean.lines().filter(|l| test(l)).count();
            let tested = count(&|l| l.starts_with("ok ") || l.starts_with("ok\t"));
            let empty = count(&|l| l.contains("[no test files]") || l.contains("[no tests to run]"));
            (tested + empty > 0)
                .then(|| format!("{} package(s) ok, {} without tests run", tested, empty))
        }
        ParserKind::Vitest | ParserKind::Auto => {
            let kept: Vec<&str> = clean
                .lines()
                .map(str::trim)
                .filter(|l| l.starts_with("Test Files ") || l.starts_with("Tests ") || l.starts_with("Tests:"))
                .collect();
            (!kept.is_empty()).then(|| kept.join(", "))
        }
        _ => None,
    }
}

fn parse_cargo(text: &str) -> Vec<Diagnostic> {
    static ERR_RE: OnceLock<Regex> = OnceLock::new();
    static TEST_FAIL_RE: OnceLock<Regex> = OnceLock::new();
    static PANIC_LOC_RE: OnceLock<Regex> = OnceLock::new();

    let err_re = ERR_RE.get_or_init(|| {
        Regex::new(r"^error(?:\[([A-Z]\d+)\])?:\s+(.+)$").unwrap()
    });
    let test_fail_re = TEST_FAIL_RE.get_or_init(|| {
        Regex::new(r"^test\s+(.+?)(?:\s+-\s+should panic)?\s+\.\.\.\s+FAILED$").unwrap()
    });
    let panic_loc_re = PANIC_LOC_RE.get_or_init(|| {
        Regex::new(r"^thread\s+'([^']+)'(?:\s+\(\d+\))?\s+panicked\s+at\s+(.+?):(\d+):(\d+):?$")
            .unwrap()
    });

    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut panicked: HashSet<String> = HashSet::new();
    let mut failed_tests: Vec<String> = Vec::new();
    let mut i = 0;

    while i < lines.len() {
        let trimmed = lines[i].trim();

        if let Some(caps) = err_re.captures(trimmed) {
            let msg = caps[2].trim().to_string();
            if msg.starts_with("aborting due to")
                || msg.starts_with("could not compile")
                || msg.starts_with("test failed, to rerun")
            {
                i += 1;
                continue;
            }
            let code = caps.get(1).map(|m| m.as_str().to_string());
            out.push(rustc_diagnostic(&lines, i, code, msg));
            i += 1;
            continue;
        }

        if let Some(caps) = panic_loc_re.captures(trimmed) {
            let detail = cargo_failure_message(&lines, i + 1)
                .unwrap_or_else(|| "panicked without a message".to_string());
            panicked.insert(caps[1].to_string());
            out.push(Diagnostic {
                file: Some(caps[2].replace('\\', "/")),
                line: caps[3].parse().ok(),
                column: caps[4].parse().ok(),
                code: Some(format!("panic:{}", &caps[1])),
                message: detail,
            });
            i += 1;
            continue;
        }

        if let Some(caps) = test_fail_re.captures(trimmed) {
            failed_tests.push(caps[1].to_string());
        }

        i += 1;
    }

    for name in failed_tests {
        if panicked.contains(&name) {
            continue;
        }
        let header = format!("---- {} stdout ----", name);
        let detail = lines
            .iter()
            .position(|l| l.trim() == header)
            .and_then(|pos| cargo_failure_message(&lines, pos + 1));
        out.push(Diagnostic {
            file: None,
            line: None,
            column: None,
            code: Some("test-failed".to_string()),
            message: match detail {
                Some(text) => format!("test {} FAILED: {}", name, text),
                None => format!("test {} FAILED", name),
            },
        });
    }

    out
}

fn cargo_failure_message(lines: &[&str], start: usize) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    let mut hidden = 0usize;
    for line in lines.iter().skip(start) {
        let text = line.trim();
        let ends_block = text.starts_with("note: run with")
            || text.starts_with("stack backtrace:")
            || text.starts_with("---- ")
            || text == "failures:"
            || (text.starts_with("thread '") && text.contains("panicked at"))
            || (text.starts_with("test ")
                && (text.ends_with("... ok") || text.ends_with("... FAILED")))
            || text.starts_with("test result:");
        if ends_block {
            break;
        }
        if text.is_empty() {
            continue;
        }
        if parts.len() < MAX_FAILURE_LINES {
            parts.push(text);
        } else {
            hidden += 1;
        }
    }
    if parts.is_empty() {
        return None;
    }
    let mut message = parts.join(" | ");
    if hidden > 0 {
        message.push_str(&format!(
            " | ... (+{} lines; run this test alone to see them)",
            hidden
        ));
    }
    Some(message)
}

fn parse_go(text: &str) -> Vec<Diagnostic> {
    static COMP_RE: OnceLock<Regex> = OnceLock::new();
    static TEST_FILE_RE: OnceLock<Regex> = OnceLock::new();
    static FAIL_NAME_RE: OnceLock<Regex> = OnceLock::new();

    let comp_re = COMP_RE.get_or_init(|| {
        Regex::new(r"^(\.?/?[^\s:]+\.go):(\d+)(?::(\d+))?:\s+(.+)$").unwrap()
    });
    let test_file_re = TEST_FILE_RE.get_or_init(|| {
        Regex::new(r"^\s*([^\s:]+\.go):(\d+):\s+(.+)$").unwrap()
    });
    let fail_name_re = FAIL_NAME_RE.get_or_init(|| {
        Regex::new(r"^---\s+FAIL:\s+(\S+)\s+\(([^)]+)\)$").unwrap()
    });

    let mut out = Vec::new();
    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("ok\t")
            || trimmed.starts_with("?   \t")
            || trimmed.starts_with("=== RUN")
            || trimmed.starts_with("--- PASS")
        {
            continue;
        }

        if let Some(caps) = comp_re.captures(trimmed) {
            out.push(Diagnostic {
                file: Some(caps[1].replace('\\', "/")),
                line: caps[2].parse().ok(),
                column: caps.get(3).and_then(|m| m.as_str().parse().ok()),
                code: None,
                message: caps[4].trim().to_string(),
            });
        } else if let Some(caps) = test_file_re.captures(raw_line) {
            out.push(Diagnostic {
                file: Some(caps[1].replace('\\', "/")),
                line: caps[2].parse().ok(),
                column: None,
                code: Some("go-test".to_string()),
                message: caps[3].trim().to_string(),
            });
        } else if let Some(caps) = fail_name_re.captures(trimmed) {
            out.push(Diagnostic {
                file: None,
                line: None,
                column: None,
                code: Some("go-fail".to_string()),
                message: format!("FAIL {} ({})", &caps[1], &caps[2]),
            });
        }
    }
    out
}

fn parse_vite(text: &str) -> Vec<Diagnostic> {
    let mut out = parse_tsc(text);

    static FILE_LOC_RE: OnceLock<Regex> = OnceLock::new();
    let file_loc_re = FILE_LOC_RE.get_or_init(|| {
        Regex::new(r"^([^\s:]+\.(?:ts|tsx|js|jsx|mjs|cjs|css|html|json)):(\d+):(\d+):?\s*(.*)$")
            .unwrap()
    });

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty()
            || line.starts_with("dist/")
            || line.starts_with("vite v")
            || line.starts_with("transforming")
            || line.starts_with("rendering chunks")
            || line.starts_with("computing gzip")
            || line.starts_with("✓")
        {
            continue;
        }

        if let Some(caps) = file_loc_re.captures(line) {
            let msg = caps[4].trim();
            if !msg.is_empty() {
                out.push(Diagnostic {
                    file: Some(caps[1].replace('\\', "/")),
                    line: caps[2].parse().ok(),
                    column: caps[3].parse().ok(),
                    code: None,
                    message: msg.to_string(),
                });
                continue;
            }
        }

        let lower = line.to_ascii_lowercase();
        if lower.contains("error during build")
            || lower.starts_with("error:")
            || lower.starts_with("x [error]")
            || lower.starts_with("✘ [error]")
            || lower.contains("err_pnpm_")
            || lower.contains("failed to resolve import")
        {
            out.push(Diagnostic::message_only(line));
        }
    }

    out
}

fn parse_generic(text: &str) -> Vec<Diagnostic> {
    static FILE_LINE_RE: OnceLock<Regex> = OnceLock::new();
    let file_line_re = FILE_LINE_RE.get_or_init(|| {
        Regex::new(r"^([^\s:]+\.[a-zA-Z0-9]{1,6}):(\d+)(?::(\d+))?:\s+(.+)$").unwrap()
    });

    let mut out = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("compiling ")
            || lower.starts_with("checking ")
            || lower.starts_with("finished ")
            || lower.starts_with("running ")
            || lower.starts_with("downloading ")
        {
            continue;
        }

        if let Some(caps) = file_line_re.captures(line) {
            out.push(Diagnostic {
                file: Some(caps[1].replace('\\', "/")),
                line: caps[2].parse().ok(),
                column: caps.get(3).and_then(|m| m.as_str().parse().ok()),
                code: None,
                message: caps[4].trim().to_string(),
            });
            continue;
        }

        if lower.contains("error")
            || lower.contains("failed")
            || lower.contains("fatal")
            || lower.contains("panic")
            || lower.contains("exception")
        {
            out.push(Diagnostic::message_only(line));
        }
    }

    out
}
