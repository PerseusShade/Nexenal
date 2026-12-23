use regex::Regex;
use serde_json::{Value, json};
use std::sync::OnceLock;

pub const CLAUDE_SETTINGS: &str = r#"{
    "hooks": {
        "PreToolUse": [
            {
                "matcher": "Bash|PowerShell",
                "hooks": [
                    { "type": "command", "command": "nexenal", "args": ["hook"], "timeout": 10 }
                ]
            }
        ]
    }
}
"#;

pub fn respond(input: &str) -> Result<Option<String>, String> {
    let event: Value =
        serde_json::from_str(input).map_err(|e| format!("Invalid hook input: {}", e))?;
    if event["hook_event_name"] != "PreToolUse" {
        return Ok(None);
    }
    let tool_input = &event["tool_input"];
    let answer = match event["tool_name"].as_str() {
        Some("Bash" | "PowerShell") if tool_input["run_in_background"] != true => {
            let command = tool_input["command"].as_str().unwrap_or("").trim();
            rewrite_command(command).map(|rewritten| {
                let mut updated = tool_input.clone();
                updated["command"] = json!(rewritten);
                json!({ "hookEventName": "PreToolUse", "updatedInput": updated })
            })
        }
        _ => None,
    };
    Ok(answer.map(|body| json!({ "hookSpecificOutput": body }).to_string()))
}

fn has_shell_syntax(text: &str) -> bool {
    text.contains(['|', '&', ';', '<', '>', '$', '(', ')', '`', '\n', '*', '{', '}'])
}

pub fn rewrite_command(command: &str) -> Option<String> {
    static TAIL_RE: OnceLock<Regex> = OnceLock::new();
    let tail_re = TAIL_RE.get_or_init(|| {
        Regex::new(
            r"\s*(?:2>&1)?\s*(?:\|\s*(?:(?:tail|head)(?:\s+(?:-n\s*)?-?\d+)?|Select-Object\s+-(?:Last|First)\s+\d+))?\s*$",
        )
        .unwrap()
    });
    let mut rewritten = String::new();
    let mut changed = false;
    for (part, separator) in split_commands(command.trim())? {
        let trimmed = part.trim();
        let cut = tail_re
            .find(trimmed)
            .map(|m| m.start())
            .unwrap_or(trimmed.len());
        let body = &trimmed[..cut];
        let pipe_decides_next =
            matches!(separator, "&&" | "||") && trimmed[cut..].contains('|');
        if pipe_decides_next || has_shell_syntax(body) || !is_noisy_command(body) {
            rewritten.push_str(part);
        } else {
            let start = part.len() - part.trim_start().len();
            let end = part.trim_end().len();
            rewritten.push_str(&part[..start]);
            rewritten.push_str("nexenal exec -- ");
            rewritten.push_str(body);
            rewritten.push_str(&part[end..]);
            changed = true;
        }
        rewritten.push_str(separator);
    }
    changed.then_some(rewritten)
}

fn split_commands(command: &str) -> Option<Vec<(&str, &'static str)>> {
    if ["<<", "@'", "@\"", "\\\"", "\\'", "\\\n", "`", "#"]
        .iter()
        .any(|unsafe_syntax| command.contains(unsafe_syntax))
    {
        return None;
    }
    let mut parts = Vec::new();
    let mut quote: Option<char> = None;
    let mut start = 0usize;
    let mut skip_until = 0usize;
    for (i, c) in command.char_indices() {
        if i < skip_until {
            continue;
        }
        if let Some(open) = quote {
            if c == open {
                quote = None;
            }
            continue;
        }
        if matches!(c, '"' | '\'') {
            quote = Some(c);
            continue;
        }
        let rest = &command[i..];
        let separator = ["&&", "||", ";", "\n"]
            .into_iter()
            .find(|separator| rest.starts_with(separator));
        if let Some(separator) = separator {
            parts.push((&command[start..i], separator));
            start = i + separator.len();
            skip_until = start;
        }
    }
    if quote.is_some() {
        return None;
    }
    parts.push((&command[start..], ""));
    Some(parts)
}

fn is_noisy_command(command: &str) -> bool {
    let words: Vec<&str> = command.split_whitespace().collect();
    let wants_raw_output = words.iter().any(|w| {
        matches!(
            *w,
            "--nocapture"
                | "--no-capture"
                | "--show-output"
                | "--list"
                | "--help"
                | "-h"
                | "--version"
                | "--watch"
                | "-w"
                | "-v"
                | "-vv"
                | "--verbose"
                | "-json"
                | "--json"
                | "-f"
                | "--format"
                | "--showConfig"
                | "--listFiles"
                | "--print-config"
        ) || ["--message-format", "--format=", "--reporter", "-bench"]
            .iter()
            .any(|flag| w.starts_with(flag))
    });
    if wants_raw_output {
        return false;
    }
    let is_checker = |name: &str| matches!(name, "tsc" | "eslint" | "vitest");
    let is_script = |name: &str| {
        matches!(
            name,
            "build" | "test" | "lint" | "typecheck" | "type-check" | "check"
        )
    };
    match words.as_slice() {
        ["cargo", rest @ ..] => {
            let sub = rest.iter().find(|w| !w.starts_with('+'));
            matches!(sub, Some(&("test" | "t" | "check" | "c" | "build" | "b" | "clippy")))
        }
        ["go", "test" | "build" | "vet", ..] => true,
        ["npx" | "bunx", name, ..] => is_checker(name),
        ["npm" | "pnpm" | "yarn", "exec", name, ..] => is_checker(name),
        ["npm" | "pnpm" | "yarn", "run", name, ..] => is_script(name),
        ["npm", "test" | "t", ..] => true,
        ["pnpm" | "yarn", name, ..] => is_script(name) || is_checker(name),
        [name, ..] => is_checker(name),
        [] => false,
    }
}
