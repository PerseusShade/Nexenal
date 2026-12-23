use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputMode {
    Human,
    Ai,
    Json,
}

impl OutputMode {
    pub fn from_flags(ai: bool, json: bool) -> Self {
        if json {
            Self::Json
        } else if ai {
            Self::Ai
        } else {
            Self::Human
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub message: String,
}

impl Diagnostic {
    pub fn message_only(message: impl Into<String>) -> Self {
        Self {
            file: None,
            line: None,
            column: None,
            code: None,
            message: message.into(),
        }
    }

    pub fn format_compact(&self) -> String {
        let mut out = String::new();
        if let Some(ref file) = self.file {
            out.push_str(file);
            if let Some(line) = self.line {
                out.push(':');
                out.push_str(&line.to_string());
                if let Some(col) = self.column {
                    out.push(':');
                    out.push_str(&col.to_string());
                }
            }
            out.push(' ');
        }
        if let Some(ref code) = self.code {
            out.push('[');
            out.push_str(code);
            out.push_str("] ");
        }
        out.push_str(self.message.trim());
        out
    }
}

pub fn strip_ansi(input: &str) -> String {
    static ANSI_RE: OnceLock<Regex> = OnceLock::new();
    let re = ANSI_RE.get_or_init(|| {
        Regex::new(r"\x1B(?:\[[0-9;?]*[ -/]*[@-~]|\][^\x07\x1B]*(?:\x07|\x1B\\))").unwrap()
    });
    re.replace_all(input, "").into_owned()
}

pub fn emit(text: &str) {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(text.as_bytes());
    if !text.is_empty() && !text.ends_with('\n') {
        let _ = out.write_all(b"\n");
    }
    let _ = out.flush();
}

pub fn shell_quote(text: &str) -> String {
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || "_-./\\:~^@=+,".contains(c));
    if plain {
        text.to_string()
    } else {
        format!("\"{}\"", text)
    }
}

pub fn format_duration(ms: u128) -> String {
    if ms < 1000 {
        format!("{}ms", ms)
    } else {
        format!("{:.2}s", (ms as f64) / 1000.0)
    }
}

pub fn normalize_rel_path(path: &std::path::Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    s.strip_prefix("./").unwrap_or(&s).to_string()
}

pub fn clean_windows_verbatim(path: &std::path::Path) -> String {
    let s = path.display().to_string();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        stripped.to_string()
    } else {
        s
    }
}
