use serde::Serialize;
use std::collections::HashSet;
use std::path::Path;
use tree_sitter::{Language, Node, Parser};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Rust,
    Go,
    TypeScript,
    Tsx,
    Python,
    Markdown,
}

impl Lang {
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "rs" => Some(Self::Rust),
            "go" => Some(Self::Go),
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            "tsx" | "js" | "jsx" | "mjs" | "cjs" => Some(Self::Tsx),
            "py" | "pyi" => Some(Self::Python),
            "md" | "mdx" | "markdown" => Some(Self::Markdown),
            _ => None,
        }
    }

    fn grammar(self) -> Option<Language> {
        match self {
            Self::Rust => Some(tree_sitter_rust::LANGUAGE.into()),
            Self::Go => Some(tree_sitter_go::LANGUAGE.into()),
            Self::TypeScript => Some(tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()),
            Self::Tsx => Some(tree_sitter_typescript::LANGUAGE_TSX.into()),
            Self::Python => Some(tree_sitter_python::LANGUAGE.into()),
            Self::Markdown => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Symbol {
    pub name: String,
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    pub start: usize,
    pub end: usize,
    pub public: bool,
    #[serde(skip)]
    pub depth: usize,
    #[serde(skip)]
    pub name_line: usize,
}

impl Symbol {
    pub fn full_name(&self) -> String {
        join_path(self.parent.as_deref(), &self.name)
    }

    pub fn range(&self) -> String {
        format_range(self.start, self.end)
    }
}

#[derive(Debug, Clone, Default)]
pub struct FileSymbols {
    pub symbols: Vec<Symbol>,
    pub syntax_errors: bool,
}

pub fn format_range(start: usize, end: usize) -> String {
    if start == end {
        start.to_string()
    } else {
        format!("{}-{}", start, end)
    }
}

pub fn extract(lang: Lang, source: &str) -> FileSymbols {
    let Some(grammar) = lang.grammar() else {
        return FileSymbols {
            symbols: markdown_sections(source),
            syntax_errors: false,
        };
    };
    let mut parser = Parser::new();
    let tree = parser
        .set_language(&grammar)
        .ok()
        .and_then(|_| parser.parse(source, None));
    let Some(tree) = tree else {
        return FileSymbols {
            symbols: Vec::new(),
            syntax_errors: true,
        };
    };

    let mut walker = Walker {
        source,
        out: Vec::new(),
        exported: HashSet::new(),
    };
    let scope = Scope::default();
    let root = tree.root_node();
    for node in named_children(root) {
        match lang {
            Lang::Rust => walker.rust(node, &scope),
            Lang::Go => walker.go(node),
            Lang::TypeScript | Lang::Tsx => walker.script(node, node, &scope),
            Lang::Python => walker.python(node, node, &scope),
            Lang::Markdown => {}
        }
    }

    let Walker {
        mut out, exported, ..
    } = walker;
    for symbol in &mut out {
        if symbol.parent.is_none() && exported.contains(&symbol.name) {
            symbol.public = true;
        }
    }
    out.sort_by_key(|s| (s.start, s.depth, s.name_line));
    FileSymbols {
        symbols: out,
        syntax_errors: root.has_error(),
    }
}

fn join_path(parent: Option<&str>, name: &str) -> String {
    match parent {
        Some(parent) => format!("{}::{}", parent, name),
        None => name.to_string(),
    }
}

#[derive(Default, Clone)]
struct Scope {
    parent: Option<String>,
    depth: usize,
    public: bool,
    functions_only: bool,
}

impl Scope {
    fn child(&self, name: &str, public: bool, functions_only: bool) -> Self {
        Self {
            parent: Some(join_path(self.parent.as_deref(), name)),
            depth: self.depth + 1,
            public,
            functions_only,
        }
    }
}

struct Walker<'a> {
    source: &'a str,
    out: Vec<Symbol>,
    exported: HashSet<String>,
}

struct Found<'t> {
    name: String,
    kind: &'static str,
    range: Node<'t>,
    name_node: Node<'t>,
    public: bool,
}

impl<'a> Walker<'a> {
    fn text(&self, node: Node) -> &'a str {
        &self.source[node.byte_range()]
    }

    fn field_text(&self, node: Node, field: &str) -> Option<&'a str> {
        node.child_by_field_name(field).map(|n| self.text(n))
    }

    fn push(&mut self, found: Found, scope: &Scope) {
        self.out.push(Symbol {
            start: leading_row(found.range) + 1,
            end: last_row(found.range) + 1,
            name_line: found.name_node.start_position().row + 1,
            name: found.name,
            kind: found.kind,
            parent: scope.parent.clone(),
            public: found.public,
            depth: scope.depth,
        });
    }

    fn rust(&mut self, node: Node, scope: &Scope) {
        let kind = match node.kind() {
            "function_item" | "function_signature_item" => "fn",
            "struct_item" => "struct",
            "enum_item" => "enum",
            "union_item" => "union",
            "trait_item" => "trait",
            "const_item" => "const",
            "static_item" => "static",
            "type_item" | "associated_type" => "type",
            "mod_item" => "mod",
            "macro_definition" => "macro",
            "impl_item" => return self.rust_impl(node, scope),
            "foreign_mod_item" | "ERROR" if !scope.functions_only => {
                let body = node.child_by_field_name("body").unwrap_or(node);
                for child in named_children(body) {
                    self.rust(child, scope);
                }
                return;
            }
            _ => return,
        };
        if scope.functions_only && kind != "fn" {
            return;
        }
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name_node).to_string();
        if name == "_" {
            return;
        }
        let public = scope.public
            || named_children(node)
                .iter()
                .any(|c| c.kind() == "visibility_modifier");
        let body = node.child_by_field_name("body");
        self.push(
            Found {
                name: name.clone(),
                kind,
                range: node,
                name_node,
                public,
            },
            scope,
        );
        if let Some(body) = body
            && matches!(kind, "fn" | "trait" | "mod")
        {
            let inner = scope.child(&name, kind == "trait" && public, kind == "fn");
            for child in named_children(body) {
                self.rust(child, &inner);
            }
        }
    }

    fn rust_impl(&mut self, node: Node, scope: &Scope) {
        if scope.functions_only {
            return;
        }
        let Some(target) = node.child_by_field_name("type") else {
            return;
        };
        let owner = base_type(self.text(target));
        let body = node.child_by_field_name("body");
        let name = match self.field_text(node, "trait") {
            Some(name) => format!("impl {} for {}", base_type(name), owner),
            None => format!("impl {}", owner),
        };
        self.push(
            Found {
                name,
                kind: "impl",
                range: node,
                name_node: node,
                public: false,
            },
            scope,
        );
        if let Some(body) = body {
            let inner = scope.child(&owner, false, false);
            for child in named_children(body) {
                self.rust(child, &inner);
            }
        }
    }

    fn go(&mut self, node: Node) {
        let scope = Scope::default();
        match node.kind() {
            "ERROR" => {
                for child in named_children(node) {
                    self.go(child);
                }
            }
            "function_declaration" | "method_declaration" => {
                let Some(name_node) = node.child_by_field_name("name") else {
                    return;
                };
                let receiver = node
                    .child_by_field_name("receiver")
                    .and_then(|list| named_children(list).into_iter().next())
                    .and_then(|param| self.field_text(param, "type"))
                    .map(|text| base_type(text.split('[').next().unwrap_or(text)));
                let name = self.text(name_node).to_string();
                let scope = match &receiver {
                    Some(owner) => Scope {
                        parent: Some(owner.clone()),
                        ..scope
                    },
                    None => scope,
                };
                self.push(
                    Found {
                        public: starts_uppercase(&name),
                        name,
                        kind: if receiver.is_some() { "method" } else { "func" },
                        range: node,
                        name_node,
                    },
                    &scope,
                );
            }
            "type_declaration" | "const_declaration" | "var_declaration" => {
                let kind = match node.kind() {
                    "type_declaration" => "type",
                    "const_declaration" => "const",
                    _ => "var",
                };
                let mut specs = Vec::new();
                for child in named_children(node) {
                    if child.kind() == "var_spec_list" {
                        specs.extend(named_children(child));
                    } else {
                        specs.push(child);
                    }
                }
                specs.retain(|s| s.kind().ends_with("_spec") || s.kind() == "type_alias");
                let single = specs.len() == 1;
                for spec in specs {
                    for name_node in children_by_field(spec, "name") {
                        let name = self.text(name_node).to_string();
                        if name == "_" || name == "," {
                            continue;
                        }
                        self.push(
                            Found {
                                public: starts_uppercase(&name),
                                name,
                                kind,
                                range: if single { node } else { spec },
                                name_node,
                            },
                            &scope,
                        );
                    }
                }
            }
            _ => {}
        }
    }

    fn script(&mut self, node: Node, outer: Node, scope: &Scope) {
        let exported = outer.kind() == "export_statement";
        let public = exported && (scope.parent.is_none() || scope.public);
        let kind = match node.kind() {
            "export_statement" => return self.script_export(node, scope),
            "ambient_declaration" | "ERROR" if !scope.functions_only => {
                for child in named_children(node) {
                    self.script(child, if exported { outer } else { node }, scope);
                }
                return;
            }
            "expression_statement" if !scope.functions_only => {
                for child in named_children(node) {
                    if child.kind() == "internal_module" {
                        self.script(child, outer, scope);
                    }
                }
                return;
            }
            "lexical_declaration" | "variable_declaration" => {
                return self.script_variables(node, outer, scope, public);
            }
            "function_declaration"
            | "generator_function_declaration"
            | "function_signature"
            | "function_expression"
            | "arrow_function" => "function",
            "class_declaration" | "abstract_class_declaration" | "class" => "class",
            "interface_declaration" => "interface",
            "type_alias_declaration" => "type",
            "enum_declaration" => "enum",
            "internal_module" | "module" => "namespace",
            _ => return,
        };
        if scope.functions_only && kind != "function" {
            return;
        }
        let name_node = node.child_by_field_name("name");
        let name = name_node
            .map(|n| self.text(n).trim_matches(['"', '\'']).to_string())
            .unwrap_or_else(|| "default".to_string());
        let body = node.child_by_field_name("body");
        self.push(
            Found {
                name: name.clone(),
                kind,
                range: outer,
                name_node: name_node.unwrap_or(node),
                public,
            },
            scope,
        );
        let Some(body) = body else {
            return;
        };
        match kind {
            "class" => {
                let inner = scope.child(&name, public, false);
                for member in named_children(body) {
                    self.script_member(member, &inner);
                }
            }
            "namespace" | "function" => {
                let inner = scope.child(&name, public && kind == "namespace", kind == "function");
                for child in named_children(body) {
                    self.script(child, child, &inner);
                }
            }
            _ => {}
        }
    }

    fn script_export(&mut self, node: Node, scope: &Scope) {
        if let Some(declaration) = node.child_by_field_name("declaration") {
            self.script(declaration, node, scope);
            return;
        }
        if let Some(value) = node.child_by_field_name("value") {
            if value.kind() == "identifier" {
                self.exported.insert(self.text(value).to_string());
            } else {
                self.script(value, node, scope);
            }
            return;
        }
        if node.child_by_field_name("source").is_some() {
            return;
        }
        for clause in named_children(node) {
            if clause.kind() == "export_clause" {
                for spec in named_children(clause) {
                    if let Some(name) = self.field_text(spec, "name") {
                        self.exported.insert(name.to_string());
                    }
                }
            }
        }
    }

    fn script_variables(&mut self, node: Node, outer: Node, scope: &Scope, public: bool) {
        let declarators: Vec<Node> = named_children(node)
            .into_iter()
            .filter(|c| c.kind() == "variable_declarator")
            .collect();
        let keyword = self
            .text(node)
            .split_whitespace()
            .next()
            .unwrap_or("const");
        for declarator in &declarators {
            let Some(name_node) = declarator.child_by_field_name("name") else {
                continue;
            };
            if name_node.kind() != "identifier" {
                continue;
            }
            let function = declarator
                .child_by_field_name("value")
                .and_then(|value| self.wrapped_function(value));
            if scope.functions_only && function.is_none() {
                continue;
            }
            let body = function.and_then(|f| f.child_by_field_name("body"));
            let name = self.text(name_node).to_string();
            let single = declarators.len() == 1;
            let kind = match (function.is_some(), keyword) {
                (true, _) => "function",
                (false, "let") => "let",
                (false, "var") => "var",
                (false, _) => "const",
            };
            self.push(
                Found {
                    name: name.clone(),
                    kind,
                    range: if single { outer } else { *declarator },
                    name_node,
                    public,
                },
                scope,
            );
            if let Some(body) = body
                && body.kind() == "statement_block"
            {
                let inner = scope.child(&name, false, true);
                for child in named_children(body) {
                    self.script(child, child, &inner);
                }
            }
        }
    }

    fn wrapped_function<'t>(&self, value: Node<'t>) -> Option<Node<'t>> {
        match value.kind() {
            "arrow_function" | "function_expression" | "generator_function" => Some(value),
            "call_expression" => {
                let callee = self.field_text(value, "function")?;
                let name = callee.strip_prefix("React.").unwrap_or(callee);
                if !name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$') {
                    return None;
                }
                let args = value.child_by_field_name("arguments")?;
                self.wrapped_function(named_children(args).into_iter().next()?)
            }
            _ => None,
        }
    }

    fn script_member(&mut self, node: Node, scope: &Scope) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let function = node
            .child_by_field_name("value")
            .and_then(|value| self.wrapped_function(value));
        let kind = match node.kind() {
            "method_definition" | "abstract_method_signature" | "method_signature" => "method",
            "public_field_definition" | "field_definition" if function.is_some() => "method",
            "public_field_definition" | "field_definition" => "field",
            _ => return,
        };
        let name = self.text(name_node).to_string();
        let restricted = name.starts_with('#')
            || named_children(node).iter().any(|c| {
                c.kind() == "accessibility_modifier" && self.text(*c) != "public"
            });
        self.push(
            Found {
                name,
                kind,
                range: node,
                name_node,
                public: scope.public && !restricted,
            },
            scope,
        );
    }

    fn python(&mut self, node: Node, outer: Node, scope: &Scope) {
        let kind = match node.kind() {
            "decorated_definition" => {
                if let Some(inner) = node.child_by_field_name("definition") {
                    self.python(inner, node, scope);
                }
                return;
            }
            "function_definition" => "def",
            "class_definition" => "class",
            "expression_statement" if !scope.functions_only => {
                return self.python_assignment(node, scope);
            }
            "if_statement" | "try_statement" | "else_clause" | "elif_clause"
            | "except_clause" | "finally_clause" | "with_statement" | "block" | "ERROR"
                if !scope.functions_only =>
            {
                for child in named_children(node) {
                    self.python(child, child, scope);
                }
                return;
            }
            _ => return,
        };
        if scope.functions_only && kind != "def" {
            return;
        }
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name_node).to_string();
        let body = node.child_by_field_name("body");
        let public = !name.starts_with('_') && (scope.parent.is_none() || scope.public);
        self.push(
            Found {
                name: name.clone(),
                kind,
                range: outer,
                name_node,
                public,
            },
            scope,
        );
        if let Some(body) = body {
            let inner = scope.child(&name, public && kind == "class", kind == "def");
            for child in named_children(body) {
                self.python(child, child, &inner);
            }
        }
    }

    fn python_assignment(&mut self, node: Node, scope: &Scope) {
        let Some(assignment) = named_children(node)
            .into_iter()
            .find(|c| c.kind() == "assignment")
        else {
            return;
        };
        let Some(target) = assignment
            .child_by_field_name("left")
            .filter(|n| n.kind() == "identifier")
        else {
            return;
        };
        let name = self.text(target).to_string();
        let constant = name.chars().any(|c| c.is_ascii_uppercase())
            && !name.chars().any(|c| c.is_lowercase());
        self.push(
            Found {
                kind: match (scope.parent.is_some(), constant) {
                    (true, _) => "field",
                    (false, true) => "const",
                    (false, false) => "var",
                },
                range: node,
                name_node: target,
                public: !name.starts_with('_') && (scope.parent.is_none() || scope.public),
                name,
            },
            scope,
        );
    }
}

fn named_children(node: Node) -> Vec<Node> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

fn children_by_field<'t>(node: Node<'t>, field: &str) -> Vec<Node<'t>> {
    let mut cursor = node.walk();
    node.children_by_field_name(field, &mut cursor).collect()
}

fn last_row(node: Node) -> usize {
    let start = node.start_position();
    let end = node.end_position();
    if end.column == 0 && end.row > start.row {
        end.row - 1
    } else {
        end.row
    }
}

fn leading_row(node: Node) -> usize {
    let mut first = node.start_position().row;
    let mut current = node;
    while let Some(previous) = current.prev_named_sibling() {
        let attached = matches!(
            previous.kind(),
            "attribute_item" | "line_comment" | "block_comment" | "comment" | "decorator"
        );
        let own_line = previous
            .prev_named_sibling()
            .is_none_or(|before| last_row(before) < previous.start_position().row);
        if !attached || !own_line || last_row(previous) + 1 < first {
            break;
        }
        first = previous.start_position().row;
        current = previous;
    }
    first
}

fn base_type(text: &str) -> String {
    let head = text.split('<').next().unwrap_or(text);
    let head = head.rsplit("::").next().unwrap_or(head);
    head.trim_start_matches(['*', '&', ' ']).trim().to_string()
}

fn starts_uppercase(name: &str) -> bool {
    name.chars().next().is_some_and(char::is_uppercase)
}

fn markdown_sections(source: &str) -> Vec<Symbol> {
    let lines: Vec<&str> = source.lines().collect();
    let mut headings: Vec<(usize, usize, String)> = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    let mut first = 0usize;
    if lines.first().map(|l| l.trim_end()) == Some("---")
        && let Some(close) = lines.iter().skip(1).position(|l| l.trim_end() == "---")
    {
        first = close + 2;
    }

    for (index, line) in lines.iter().enumerate().skip(first) {
        let text = line.trim_start();
        if line.len() - text.len() > 3 {
            continue;
        }
        let marker = text.chars().next().unwrap_or(' ');
        let run = text.chars().take_while(|c| *c == marker).count();
        if let Some((open, length)) = fence {
            if marker == open && run >= length && text[run..].trim().is_empty() {
                fence = None;
            }
            continue;
        }
        if matches!(marker, '`' | '~') && run >= 3 {
            fence = Some((marker, run));
            continue;
        }
        if marker == '#' && run <= 6 {
            let rest = &text[run..];
            if rest.is_empty() || rest.starts_with([' ', '\t']) {
                let title = rest.trim().trim_end_matches('#').trim();
                headings.push((index, run, title.to_string()));
            }
            continue;
        }
        let underline = matches!(marker, '=' | '-') && text.trim_end().len() == run;
        if underline && index > first {
            let above = lines[index - 1].trim();
            let plain = !above.is_empty()
                && !above.starts_with(['#', '>', '-', '*', '+', '|', '`', '~', '=']);
            if plain && headings.last().map(|h| h.0) != Some(index - 1) {
                let level = if marker == '=' { 1 } else { 2 };
                headings.push((index - 1, level, above.to_string()));
            }
        }
    }

    let mut open: Vec<(usize, String)> = Vec::new();
    let mut out = Vec::with_capacity(headings.len());
    for (position, (row, level, title)) in headings.iter().enumerate() {
        while open.last().is_some_and(|(l, _)| l >= level) {
            open.pop();
        }
        let end = headings[position + 1..]
            .iter()
            .find(|(_, other, _)| other <= level)
            .map(|(next, _, _)| *next)
            .unwrap_or(lines.len());
        let last_text = (*row..end)
            .rev()
            .find(|i| !lines[*i].trim().is_empty())
            .unwrap_or(*row);
        let parent = open
            .iter()
            .map(|(_, name)| name.as_str())
            .collect::<Vec<_>>()
            .join("::");
        out.push(Symbol {
            name: title.clone(),
            kind: "section",
            parent: (!parent.is_empty()).then_some(parent),
            start: row + 1,
            end: last_text + 1,
            public: false,
            depth: open.len(),
            name_line: row + 1,
        });
        open.push((*level, title.clone()));
    }
    out
}
