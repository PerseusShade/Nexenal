use crate::logs;
use crate::output::{Diagnostic, OutputMode, emit, format_duration, strip_ansi};
use crate::parsers::{ParserKind, extract_diagnostics, success_diagnostics, success_summary};
use serde::Serialize;
use std::io::ErrorKind;
use std::path::Path;
use std::process::{Command, Output};
use std::time::Instant;

const HEAD_LINES: usize = 15;
const SUCCESS_TAIL_LINES: usize = 5;

pub struct ExecOptions {
    pub command: Vec<String>,
    pub parser: Option<String>,
    pub max_lines: usize,
    pub max_errors: usize,
    pub mode: OutputMode,
}

#[derive(Debug, Serialize)]
pub struct ExecReport {
    pub command: String,
    pub ok: bool,
    pub exit_code: i32,
    pub duration_ms: u128,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<Diagnostic>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub output: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log: Option<String>,
}

pub fn execute(opts: &ExecOptions, root: Option<&Path>) -> Result<i32, String> {
    let start = Instant::now();
    let output = spawn(&opts.command)?;
    let duration_ms = start.elapsed().as_millis();
    let raw = combine(&output);
    let exit_code = output.status.code().unwrap_or(1);
    let command = opts.command.join(" ");
    let kind = parser_for(opts.parser.as_deref(), &command);
    let ok = exit_code == 0;

    let mut report = ExecReport {
        command,
        ok,
        exit_code,
        duration_ms,
        summary: None,
        diagnostics: Vec::new(),
        output: Vec::new(),
        log: None,
    };
    let clean = strip_ansi(&raw);
    let lines: Vec<&str> = clean.lines().map(str::trim_end).collect();
    let mut incomplete = !ok;
    if kind == ParserKind::Generic {
        report.output = head_and_tail(&lines, opts.max_lines);
        incomplete = report.output.len() < lines.len();
    } else if ok {
        report.summary = success_summary(kind, &raw);
        report.diagnostics = success_diagnostics(kind, &raw);
        if report.summary.is_none() && matches!(kind, ParserKind::Auto | ParserKind::Vite) {
            let filled: Vec<&str> = lines.iter().copied().filter(|l| !l.is_empty()).collect();
            let skipped = filled.len().saturating_sub(SUCCESS_TAIL_LINES);
            report.output = filled[skipped..].iter().map(|l| l.to_string()).collect();
            incomplete = skipped > 0;
        }
        incomplete |= report.diagnostics.len() > opts.max_errors;
    } else {
        report.diagnostics = extract_diagnostics(kind, &raw, exit_code);
    }
    if incomplete && !raw.trim().is_empty() {
        report.log = Some(logs::save(root, &report.command, &raw)?);
    }

    let text = render(&report, opts);
    emit(&text);
    Ok(exit_code)
}

fn parser_for(declared: Option<&str>, command: &str) -> ParserKind {
    match ParserKind::from_str_or_cmd(declared, Some(command)) {
        ParserKind::Vite if declared.is_none() => ParserKind::Auto,
        kind => kind,
    }
}

fn spawn(command: &[String]) -> Result<Output, String> {
    let (program, args) = command
        .split_first()
        .ok_or_else(|| "No command given".to_string())?;
    let mut candidates = vec![program.clone()];
    if cfg!(windows) && Path::new(program).extension().is_none() {
        candidates.push(format!("{}.cmd", program));
        candidates.push(format!("{}.bat", program));
    }
    for candidate in &candidates {
        match Command::new(candidate).args(args).output() {
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Failed to run '{}': {}", program, e)),
            Ok(output) => return Ok(output),
        }
    }
    Err(format!("Command '{}' not found", program))
}

pub fn combine(output: &Output) -> String {
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    if !output.stderr.is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&String::from_utf8_lossy(&output.stderr));
    }
    text
}

fn head_and_tail(lines: &[&str], max_lines: usize) -> Vec<String> {
    if lines.len() <= max_lines {
        return lines.iter().map(|l| l.to_string()).collect();
    }
    let head = HEAD_LINES.min(max_lines / 4);
    let tail = max_lines.saturating_sub(head + 1);
    let mut out: Vec<String> = lines[..head].iter().map(|l| l.to_string()).collect();
    out.push(format!("... (+{} lines)", lines.len() - head - tail));
    out.extend(lines[lines.len() - tail..].iter().map(|l| l.to_string()));
    out
}

fn render(report: &ExecReport, opts: &ExecOptions) -> String {
    if opts.mode == OutputMode::Json {
        return serde_json::to_string_pretty(report).unwrap_or_default();
    }
    let mut out = if report.ok {
        format!("OK [{}]", report.command)
    } else {
        format!("FAIL [{}] exit {}", report.command, report.exit_code)
    };
    out.push_str(&format!(" ({})", format_duration(report.duration_ms)));
    if let Some(ref summary) = report.summary {
        out.push_str(&format!(" {}", summary));
    }
    out.push('\n');
    for diagnostic in report.diagnostics.iter().take(opts.max_errors) {
        out.push_str(&format!("  {}\n", diagnostic.format_compact()));
    }
    let hidden = report.diagnostics.len().saturating_sub(opts.max_errors);
    if hidden > 0 {
        out.push_str(&format!("  ... (+{} more in the log)\n", hidden));
    }
    for line in &report.output {
        out.push_str(line);
        out.push('\n');
    }
    if let Some(ref log) = report.log {
        out.push_str(&format!("full output: {}\n", log));
    }
    out
}
