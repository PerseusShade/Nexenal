use crate::output::{OutputMode, format_duration};
use rayon::prelude::*;
use regex::Regex;
use serde::Serialize;
use std::collections::BTreeMap;
use std::process::Command;
use std::sync::OnceLock;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl SemVer {
    pub fn format(&self) -> String {
        format!("{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolCheckResult {
    pub tool: String,
    pub required: String,
    pub found: Option<String>,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorReport {
    pub ok: bool,
    pub duration_ms: u128,
    pub tools: Vec<ToolCheckResult>,
}

pub fn run_doctor(toolchain: &BTreeMap<String, String>) -> DoctorReport {
    let start = Instant::now();
    let entries: Vec<(&String, &String)> = toolchain.iter().collect();

    let mut tools: Vec<ToolCheckResult> = entries
        .par_iter()
        .map(|(tool, constraint)| check_single_tool(tool, constraint))
        .collect();

    tools.sort_by(|a, b| a.tool.cmp(&b.tool));
    let ok = tools.iter().all(|t| t.ok);

    DoctorReport {
        ok,
        duration_ms: start.elapsed().as_millis(),
        tools,
    }
}

pub fn print_doctor_report(report: &DoctorReport, mode: OutputMode) {
    match mode {
        OutputMode::Json => {
            if let Ok(json) = serde_json::to_string_pretty(report) {
                println!("{}", json);
            }
        }
        OutputMode::Ai => {
            if report.tools.is_empty() {
                println!("OK [doctor: no toolchain constraints declared]");
                return;
            }
            if report.ok {
                let summary: Vec<String> = report
                    .tools
                    .iter()
                    .map(|t| {
                        format!(
                            "{} {}",
                            t.tool,
                            t.found.as_deref().unwrap_or("ok")
                        )
                    })
                    .collect();
                println!(
                    "OK [doctor: {}] ({})",
                    summary.join(", "),
                    format_duration(report.duration_ms)
                );
            } else {
                let failed = report.tools.iter().filter(|t| !t.ok).count();
                println!(
                    "FAIL [doctor: {}/{} failed] ({})",
                    failed,
                    report.tools.len(),
                    format_duration(report.duration_ms)
                );
                for t in report.tools.iter().filter(|t| !t.ok) {
                    let detail = t
                        .error
                        .clone()
                        .unwrap_or_else(|| format!("found {:?}, required {}", t.found, t.required));
                    println!("  {}: {}", t.tool, detail);
                }
            }
        }
        OutputMode::Human => {
            if report.tools.is_empty() {
                println!("No [toolchain] constraints defined in nexenal.toml.");
                return;
            }
            println!(
                "Nexenal [Doctor] checking {} tool(s) ({}):",
                report.tools.len(),
                format_duration(report.duration_ms)
            );
            for t in &report.tools {
                let status = if t.ok { "PASS" } else { "FAIL" };
                let found = t.found.as_deref().unwrap_or("not found");
                if let Some(ref err) = t.error {
                    println!(
                        "  [{}] {:<12} required {:<12} ({})",
                        status, t.tool, t.required, err
                    );
                } else {
                    println!(
                        "  [{}] {:<12} found {:<12} (required {})",
                        status, t.tool, found, t.required
                    );
                }
            }
        }
    }
}

fn check_single_tool(tool: &str, constraint: &str) -> ToolCheckResult {
    let version_arg = match tool.to_ascii_lowercase().as_str() {
        "go" => "version",
        _ => "--version",
    };

    let output = run_version_cmd(tool, version_arg);
    match output {
        Ok(raw) => {
            if let Some(ver) = extract_semver(&raw) {
                match satisfies_constraint(ver, constraint) {
                    Ok(true) => ToolCheckResult {
                        tool: tool.to_string(),
                        required: constraint.to_string(),
                        found: Some(ver.format()),
                        ok: true,
                        error: None,
                    },
                    Ok(false) => ToolCheckResult {
                        tool: tool.to_string(),
                        required: constraint.to_string(),
                        found: Some(ver.format()),
                        ok: false,
                        error: Some(format!(
                            "version {} does not satisfy '{}'",
                            ver.format(),
                            constraint
                        )),
                    },
                    Err(e) => ToolCheckResult {
                        tool: tool.to_string(),
                        required: constraint.to_string(),
                        found: Some(ver.format()),
                        ok: false,
                        error: Some(e),
                    },
                }
            } else {
                ToolCheckResult {
                    tool: tool.to_string(),
                    required: constraint.to_string(),
                    found: None,
                    ok: false,
                    error: Some("could not parse version output".to_string()),
                }
            }
        }
        Err(err) => ToolCheckResult {
            tool: tool.to_string(),
            required: constraint.to_string(),
            found: None,
            ok: false,
            error: Some(err),
        },
    }
}

fn run_version_cmd(tool: &str, arg: &str) -> Result<String, String> {
    let direct = Command::new(tool).arg(arg).output();
    if let Ok(out) = direct {
        let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
        combined.push('\n');
        combined.push_str(&String::from_utf8_lossy(&out.stderr));
        if out.status.success() || !combined.trim().is_empty() {
            return Ok(combined);
        }
    }

    #[cfg(target_os = "windows")]
    {
        let fallback = Command::new("cmd")
            .args(["/C", &format!("{} {}", tool, arg)])
            .output();
        if let Ok(out) = fallback
            && out.status.success()
        {
            let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
            combined.push('\n');
            combined.push_str(&String::from_utf8_lossy(&out.stderr));
            return Ok(combined);
        }
    }

    Err(format!("command '{}' not found in PATH", tool))
}

pub fn extract_semver(raw: &str) -> Option<SemVer> {
    static VER_RE: OnceLock<Regex> = OnceLock::new();
    let re = VER_RE.get_or_init(|| Regex::new(r"(\d+)\.(\d+)(?:\.(\d+))?").unwrap());
    let caps = re.captures(raw)?;
    let major = caps.get(1)?.as_str().parse().ok()?;
    let minor = caps.get(2)?.as_str().parse().ok()?;
    let patch = caps
        .get(3)
        .and_then(|m| m.as_str().parse().ok())
        .unwrap_or(0);
    Some(SemVer {
        major,
        minor,
        patch,
    })
}

pub fn satisfies_constraint(ver: SemVer, constraint: &str) -> Result<bool, String> {
    let trimmed = constraint.trim();
    if trimmed.is_empty() || trimmed == "*" {
        return Ok(true);
    }

    for part in trimmed.split(',') {
        let clause = part.trim();
        if clause.is_empty() || clause == "*" {
            continue;
        }
        let ok = if let Some(rest) = clause.strip_prefix(">=") {
            ver >= parse_req_ver(rest)?
        } else if let Some(rest) = clause.strip_prefix("<=") {
            ver <= parse_req_ver(rest)?
        } else if let Some(rest) = clause.strip_prefix('>') {
            ver > parse_req_ver(rest)?
        } else if let Some(rest) = clause.strip_prefix('<') {
            ver < parse_req_ver(rest)?
        } else if let Some(rest) = clause.strip_prefix('^') {
            let min = parse_req_ver(rest)?;
            let upper = if min.major > 0 {
                SemVer {
                    major: min.major + 1,
                    minor: 0,
                    patch: 0,
                }
            } else if min.minor > 0 {
                SemVer {
                    major: 0,
                    minor: min.minor + 1,
                    patch: 0,
                }
            } else {
                SemVer {
                    major: 0,
                    minor: 0,
                    patch: min.patch + 1,
                }
            };
            ver >= min && ver < upper
        } else if let Some(rest) = clause.strip_prefix('~') {
            let min = parse_req_ver(rest)?;
            let upper = SemVer {
                major: min.major,
                minor: min.minor + 1,
                patch: 0,
            };
            ver >= min && ver < upper
        } else if let Some(rest) = clause.strip_prefix('=') {
            ver == parse_req_ver(rest)?
        } else {
            ver == parse_req_ver(clause)?
        };
        if !ok {
            return Ok(false);
        }
    }

    Ok(true)
}

fn parse_req_ver(raw: &str) -> Result<SemVer, String> {
    let clean = raw.trim().trim_start_matches('v');
    let parts: Vec<&str> = clean.split('.').collect();
    if parts.is_empty() || parts.len() > 3 {
        return Err(format!("Invalid semver constraint '{}'", raw));
    }
    let major = parts[0]
        .parse::<u64>()
        .map_err(|_| format!("Invalid semver constraint '{}'", raw))?;
    let minor = parts
        .get(1)
        .map(|s| s.parse::<u64>())
        .transpose()
        .map_err(|_| format!("Invalid semver constraint '{}'", raw))?
        .unwrap_or(0);
    let patch = parts
        .get(2)
        .map(|s| s.parse::<u64>())
        .transpose()
        .map_err(|_| format!("Invalid semver constraint '{}'", raw))?
        .unwrap_or(0);
    Ok(SemVer {
        major,
        minor,
        patch,
    })
}
