use crate::commands::audit::{filter_by_rel_set, read_text_file};
use crate::manifest::NoCommentsConfig;
use crate::matcher::{FilterMatcher, expand_globs};
use crate::output::{Diagnostic, normalize_rel_path};
use rayon::prelude::*;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub(crate) fn check_no_comments(
    root: &Path,
    cfg: &NoCommentsConfig,
    matcher: &FilterMatcher,
    only_rel_files: Option<&BTreeSet<String>>,
) -> Result<(Vec<PathBuf>, Vec<Diagnostic>), String> {
    let default_includes: Vec<String> = if cfg.include.is_empty() {
        vec![
            "**/*.rs", "**/*.go", "**/*.ts", "**/*.tsx", "**/*.js", "**/*.jsx", "**/*.mjs",
            "**/*.cjs", "**/*.css", "**/*.scss", "**/*.html", "**/*.svg", "**/*.sql", "**/*.ps1",
            "**/*.py", "**/*.sh",
        ]
        .into_iter()
        .map(String::from)
        .collect()
    } else {
        cfg.include.clone()
    };

    let files = filter_by_rel_set(
        root,
        expand_globs(root, &default_includes, &cfg.exclude, matcher)?,
        only_rel_files,
    );

    let violations: Vec<Diagnostic> = files
        .par_iter()
        .flat_map(|path| {
            let Some(content) = read_text_file(path) else {
                return Vec::new();
            };
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let rel = normalize_rel_path(path.strip_prefix(root).unwrap_or(path));
            scan_comments_in_source(&rel, &ext, &content, &cfg.allow_prefixes)
        })
        .collect();

    Ok((files, violations))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CommentSyntax {
    CStyle {
        rust_lifetimes: bool,
        backtick_strings: bool,
        js_regex: bool,
        single_line_quotes: bool,
    },
    Css {
        line_comments: bool,
    },
    Html,
    Hash {
        triple_quotes: bool,
    },
    Sql,
}

fn syntax_for_ext(ext: &str) -> Option<CommentSyntax> {
    match ext {
        "rs" => Some(CommentSyntax::CStyle {
            rust_lifetimes: true,
            backtick_strings: false,
            js_regex: false,
            single_line_quotes: false,
        }),
        "go" => Some(CommentSyntax::CStyle {
            rust_lifetimes: false,
            backtick_strings: true,
            js_regex: false,
            single_line_quotes: true,
        }),
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => Some(CommentSyntax::CStyle {
            rust_lifetimes: false,
            backtick_strings: true,
            js_regex: true,
            single_line_quotes: true,
        }),
        "c" | "h" | "cpp" | "cc" | "hpp" | "java" | "kt" | "swift" | "cs" => {
            Some(CommentSyntax::CStyle {
                rust_lifetimes: false,
                backtick_strings: false,
                js_regex: false,
                single_line_quotes: false,
            })
        }
        "css" => Some(CommentSyntax::Css {
            line_comments: false,
        }),
        "scss" | "less" => Some(CommentSyntax::Css {
            line_comments: true,
        }),
        "html" | "htm" | "xml" | "svg" => Some(CommentSyntax::Html),
        "py" => Some(CommentSyntax::Hash {
            triple_quotes: true,
        }),
        "sh" | "bash" | "zsh" | "ps1" | "psm1" | "yml" | "yaml" | "toml" => {
            Some(CommentSyntax::Hash {
                triple_quotes: false,
            })
        }
        "sql" => Some(CommentSyntax::Sql),
        _ => None,
    }
}

fn is_allowed_comment(snippet: &str, allow_prefixes: &[String]) -> bool {
    let trimmed = snippet.trim();
    allow_prefixes.iter().any(|p| trimmed.starts_with(p))
}

#[derive(Clone, Copy)]
struct CStyleOptions {
    rust_lifetimes: bool,
    backtick_strings: bool,
    allow_line_slash: bool,
    js_regex: bool,
    single_line_quotes: bool,
}

pub fn scan_comments_in_source(
    rel_path: &str,
    ext: &str,
    content: &str,
    allow_prefixes: &[String],
) -> Vec<Diagnostic> {
    let Some(syntax) = syntax_for_ext(ext) else {
        return Vec::new();
    };

    match syntax {
        CommentSyntax::CStyle {
            rust_lifetimes,
            backtick_strings,
            js_regex,
            single_line_quotes,
        } => scan_c_style(
            rel_path,
            content,
            CStyleOptions {
                rust_lifetimes,
                backtick_strings,
                allow_line_slash: true,
                js_regex,
                single_line_quotes,
            },
            allow_prefixes,
        ),
        CommentSyntax::Css { line_comments } => scan_c_style(
            rel_path,
            content,
            CStyleOptions {
                rust_lifetimes: false,
                backtick_strings: false,
                allow_line_slash: line_comments,
                js_regex: false,
                single_line_quotes: false,
            },
            allow_prefixes,
        ),
        CommentSyntax::Html => scan_html_comments(rel_path, content, allow_prefixes),
        CommentSyntax::Hash { triple_quotes } => {
            scan_hash_comments(rel_path, content, triple_quotes, allow_prefixes)
        }
        CommentSyntax::Sql => scan_sql_comments(rel_path, content, allow_prefixes),
    }
}

fn scan_c_style(
    rel_path: &str,
    content: &str,
    opts: CStyleOptions,
    allow_prefixes: &[String],
) -> Vec<Diagnostic> {
    let bytes = content.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut diags = Vec::new();
    let mut last_non_ws: Option<u8> = None;

    while i < len {
        let b = bytes[i];

        if b == b'\n' {
            line += 1;
            i += 1;
            continue;
        }

        if opts.rust_lifetimes
            && (b == b'r' || b == b'b')
            && let Some(end_idx) = try_skip_rust_raw_string(bytes, i, &mut line)
        {
            i = end_idx;
            last_non_ws = Some(b'"');
            continue;
        }

        if b == b'"' {
            i = skip_quoted(bytes, i + 1, b'"', true, !opts.single_line_quotes, &mut line);
            last_non_ws = Some(b'"');
            continue;
        }

        if b == b'\'' {
            if opts.rust_lifetimes {
                if let Some(end_idx) = try_skip_rust_char_literal(bytes, i) {
                    i = end_idx;
                    last_non_ws = Some(b'\'');
                    continue;
                }
                last_non_ws = Some(b'\'');
                i += 1;
                continue;
            } else {
                i = skip_quoted(bytes, i + 1, b'\'', true, !opts.single_line_quotes, &mut line);
                last_non_ws = Some(b'\'');
                continue;
            }
        }

        if opts.backtick_strings && b == b'`' {
            i = skip_quoted(bytes, i + 1, b'`', !opts.rust_lifetimes, true, &mut line);
            last_non_ws = Some(b'`');
            continue;
        }

        if opts.js_regex
            && b == b'/'
            && i + 1 < len
            && bytes[i + 1] != b'/'
            && bytes[i + 1] != b'*'
            && matches!(
                last_non_ws,
                None | Some(b'(' | b'[' | b'{' | b',' | b'=' | b':' | b';' | b'!' | b'&' | b'|' | b'?')
            )
            && let Some(end_idx) = try_skip_js_regex(bytes, i)
        {
            i = end_idx;
            last_non_ws = Some(b'/');
            continue;
        }

        if opts.allow_line_slash && b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            let start = i;
            let comment_line = line;
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            let snippet = &content[start..i];
            if !is_allowed_comment(snippet, allow_prefixes) {
                diags.push(Diagnostic {
                    file: Some(rel_path.to_string()),
                    line: Some(comment_line),
                    column: None,
                    code: Some("no-comments".to_string()),
                    message: "Line comment detected".to_string(),
                });
            }
            continue;
        }

        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            let comment_line = line;
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    line += 1;
                }
                i += 1;
            }
            if i + 1 < len {
                i += 2;
            } else {
                i = len;
            }
            let snippet = &content[start..i];
            if !is_allowed_comment(snippet, allow_prefixes) {
                diags.push(Diagnostic {
                    file: Some(rel_path.to_string()),
                    line: Some(comment_line),
                    column: None,
                    code: Some("no-comments".to_string()),
                    message: "Block comment detected".to_string(),
                });
            }
            continue;
        }

        if !b.is_ascii_whitespace() {
            last_non_ws = Some(b);
        }
        i += 1;
    }

    diags
}

fn try_skip_js_regex(bytes: &[u8], start: usize) -> Option<usize> {
    let len = bytes.len();
    let mut j = start + 1;
    let mut in_class = false;
    while j < len {
        let b = bytes[j];
        if b == b'\n' || b == b'\r' {
            return None;
        }
        if b == b'\\' {
            j += 2;
            continue;
        }
        if b == b'[' {
            in_class = true;
        } else if b == b']' {
            in_class = false;
        } else if b == b'/' && !in_class {
            j += 1;
            while j < len && bytes[j].is_ascii_alphabetic() {
                j += 1;
            }
            return Some(j);
        }
        j += 1;
    }
    None
}

fn try_skip_rust_raw_string(bytes: &[u8], start: usize, line: &mut usize) -> Option<usize> {
    let mut j = start;
    if bytes[j] == b'b' {
        j += 1;
        if j >= bytes.len() || bytes[j] != b'r' {
            return None;
        }
    }
    if bytes[j] != b'r' {
        return None;
    }
    if start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_') {
        return None;
    }
    j += 1;
    let mut hashes = 0usize;
    while j < bytes.len() && bytes[j] == b'#' {
        hashes += 1;
        j += 1;
    }
    if j >= bytes.len() || bytes[j] != b'"' {
        return None;
    }
    j += 1;
    while j < bytes.len() {
        if bytes[j] == b'\n' {
            *line += 1;
        }
        if bytes[j] == b'"' {
            let mut matched = 0usize;
            while matched < hashes
                && j + 1 + matched < bytes.len()
                && bytes[j + 1 + matched] == b'#'
            {
                matched += 1;
            }
            if matched == hashes {
                return Some(j + 1 + hashes);
            }
        }
        j += 1;
    }
    Some(bytes.len())
}

fn try_skip_rust_char_literal(bytes: &[u8], start: usize) -> Option<usize> {
    let len = bytes.len();
    if start + 2 >= len {
        return None;
    }
    if bytes[start + 1] == b'\\' {
        let mut j = start + 2;
        while j < len && j < start + 12 {
            if bytes[j] == b'\'' {
                return Some(j + 1);
            }
            if bytes[j] == b'\n' {
                return None;
            }
            j += 1;
        }
        return None;
    }
    if bytes[start + 1] != b'\n' && bytes[start + 1] != b'\'' {
        let mut j = start + 1;
        while j < len && j < start + 5 {
            if bytes[j] == b'\'' {
                return Some(j + 1);
            }
            if bytes[j] == b'\n' {
                return None;
            }
            j += 1;
        }
    }
    None
}

fn skip_quoted(
    bytes: &[u8],
    mut i: usize,
    quote: u8,
    supports_escape: bool,
    allow_multiline: bool,
    line: &mut usize,
) -> usize {
    let len = bytes.len();
    while i < len {
        let b = bytes[i];
        if supports_escape && b == b'\\' && i + 1 < len {
            if bytes[i + 1] == b'\r' && i + 2 < len && bytes[i + 2] == b'\n' {
                *line += 1;
                i += 3;
                continue;
            }
            if bytes[i + 1] == b'\n' {
                *line += 1;
            }
            i += 2;
            continue;
        }
        if b == b'\n' {
            if !allow_multiline {
                return i;
            }
            *line += 1;
        }
        if b == quote {
            return i + 1;
        }
        i += 1;
    }
    len
}

fn scan_html_comments(
    rel_path: &str,
    content: &str,
    allow_prefixes: &[String],
) -> Vec<Diagnostic> {
    let bytes = content.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut diags = Vec::new();

    while i < len {
        if bytes[i] == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        if i + 3 < len && &bytes[i..i + 4] == b"<!--" {
            let start = i;
            let comment_line = line;
            i += 4;
            while i + 2 < len && &bytes[i..i + 3] != b"-->" {
                if bytes[i] == b'\n' {
                    line += 1;
                }
                i += 1;
            }
            if i + 2 < len {
                i += 3;
            } else {
                i = len;
            }
            let snippet = &content[start..i];
            if !is_allowed_comment(snippet, allow_prefixes) {
                diags.push(Diagnostic {
                    file: Some(rel_path.to_string()),
                    line: Some(comment_line),
                    column: None,
                    code: Some("no-comments".to_string()),
                    message: "HTML/XML comment detected".to_string(),
                });
            }
            continue;
        }
        i += 1;
    }

    diags
}

fn scan_hash_comments(
    rel_path: &str,
    content: &str,
    triple_quotes: bool,
    allow_prefixes: &[String],
) -> Vec<Diagnostic> {
    let bytes = content.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut diags = Vec::new();

    while i < len {
        let b = bytes[i];
        if b == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        if triple_quotes
            && (b == b'"' || b == b'\'')
            && i + 2 < len
            && bytes[i + 1] == b
            && bytes[i + 2] == b
        {
            let q = b;
            i += 3;
            while i + 2 < len && !(bytes[i] == q && bytes[i + 1] == q && bytes[i + 2] == q) {
                if bytes[i] == b'\n' {
                    line += 1;
                }
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                i += 1;
            }
            i = (i + 3).min(len);
            continue;
        }
        if b == b'"' {
            i = skip_quoted(bytes, i + 1, b'"', true, true, &mut line);
            continue;
        }
        if b == b'\'' {
            i = skip_quoted(bytes, i + 1, b'\'', true, true, &mut line);
            continue;
        }
        if b == b'#' {
            let start = i;
            let comment_line = line;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            let snippet = &content[start..i];
            let is_shebang = comment_line == 1 && snippet.starts_with("#!");
            if !is_shebang && !is_allowed_comment(snippet, allow_prefixes) {
                diags.push(Diagnostic {
                    file: Some(rel_path.to_string()),
                    line: Some(comment_line),
                    column: None,
                    code: Some("no-comments".to_string()),
                    message: "Hash comment detected".to_string(),
                });
            }
            continue;
        }
        i += 1;
    }

    diags
}

fn scan_sql_comments(
    rel_path: &str,
    content: &str,
    allow_prefixes: &[String],
) -> Vec<Diagnostic> {
    let bytes = content.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut diags = Vec::new();

    while i < len {
        let b = bytes[i];
        if b == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        if b == b'\'' {
            i += 1;
            while i < len {
                if bytes[i] == b'\n' {
                    line += 1;
                }
                if bytes[i] == b'\'' {
                    if i + 1 < len && bytes[i + 1] == b'\'' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if b == b'"' {
            i = skip_quoted(bytes, i + 1, b'"', false, true, &mut line);
            continue;
        }
        if b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            let start = i;
            let comment_line = line;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            let snippet = &content[start..i];
            if !is_allowed_comment(snippet, allow_prefixes) {
                diags.push(Diagnostic {
                    file: Some(rel_path.to_string()),
                    line: Some(comment_line),
                    column: None,
                    code: Some("no-comments".to_string()),
                    message: "SQL line comment detected".to_string(),
                });
            }
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            let comment_line = line;
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    line += 1;
                }
                i += 1;
            }
            i = (i + 2).min(len);
            let snippet = &content[start..i];
            if !is_allowed_comment(snippet, allow_prefixes) {
                diags.push(Diagnostic {
                    file: Some(rel_path.to_string()),
                    line: Some(comment_line),
                    column: None,
                    code: Some("no-comments".to_string()),
                    message: "SQL block comment detected".to_string(),
                });
            }
            continue;
        }
        i += 1;
    }

    diags
}
