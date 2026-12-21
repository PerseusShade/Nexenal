use crate::config::{Config, CustomCommand, ReplaceConfig};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

pub const MANIFEST_FILE: &str = "nexenal.toml";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ExtendsField {
    Single(String),
    Multiple(Vec<String>),
}

impl ExtendsField {
    pub fn as_list(&self) -> Vec<String> {
        match self {
            Self::Single(s) => vec![s.clone()],
            Self::Multiple(list) => list.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectMeta {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoCommentsConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub include: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
    #[serde(default)]
    pub allow_prefixes: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForbidRule {
    pub id: String,
    pub pattern: String,
    #[serde(default)]
    pub regex: bool,
    #[serde(default)]
    pub case_insensitive: bool,
    #[serde(default)]
    pub include: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JsonParityRule {
    pub id: String,
    pub files: Vec<String>,
    #[serde(default)]
    pub no_empty: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndentRule {
    #[serde(default)]
    pub id: Option<String>,
    pub include: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
    pub style: String,
    #[serde(default)]
    pub size: Option<usize>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaxLinesRule {
    #[serde(default)]
    pub id: Option<String>,
    pub max: usize,
    #[serde(default)]
    pub include: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditConfig {
    #[serde(default)]
    pub no_comments: Option<NoCommentsConfig>,
    #[serde(default)]
    pub forbid: Vec<ForbidRule>,
    #[serde(default)]
    pub json_parity: Vec<JsonParityRule>,
    #[serde(default)]
    pub indent: Vec<IndentRule>,
    #[serde(default)]
    pub require_files: Vec<String>,
    #[serde(default)]
    pub max_file_lines: Vec<MaxLinesRule>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskDef {
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub cmd: Option<String>,
    #[serde(default)]
    pub builtin: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub inputs: Vec<String>,
    #[serde(default)]
    pub outputs: Vec<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub parser: Option<String>,
    #[serde(default)]
    pub cache: Option<bool>,
    #[serde(default)]
    pub default: Option<bool>,
    #[serde(default)]
    pub allow_fail: Option<bool>,
}

impl TaskDef {
    pub fn is_default(&self) -> bool {
        self.default.unwrap_or(true)
    }

    pub fn is_cacheable(&self) -> bool {
        self.cache.unwrap_or(!self.inputs.is_empty())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    #[serde(default)]
    pub extends: Option<ExtendsField>,
    #[serde(default)]
    pub project: ProjectMeta,
    #[serde(default)]
    pub ignore: Vec<String>,
    #[serde(default)]
    pub toolchain: BTreeMap<String, String>,
    #[serde(default)]
    pub audit: AuditConfig,
    #[serde(default)]
    pub tasks: BTreeMap<String, TaskDef>,
    #[serde(default)]
    pub replace: ReplaceConfig,
    #[serde(default)]
    pub workflows: BTreeMap<String, CustomCommand>,
}

#[derive(Debug, Clone)]
pub struct LoadedManifest {
    pub root_dir: PathBuf,
    pub manifest_path: Option<PathBuf>,
    pub manifest: Manifest,
}

impl LoadedManifest {
    pub fn merged_ignores(&self, global: &Config) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for item in global.global.ignore.iter().chain(self.manifest.ignore.iter()) {
            if seen.insert(item.clone()) {
                out.push(item.clone());
            }
        }
        out
    }

    pub fn merged_config(&self, global: &Config) -> Config {
        let mut cfg = global.clone();
        cfg.global.ignore = self.merged_ignores(global);
        for (k, v) in &self.manifest.replace.rules {
            cfg.replace.rules.insert(k.clone(), v.clone());
        }
        for (k, v) in &self.manifest.replace.rulesets {
            cfg.replace.rulesets.insert(k.clone(), v.clone());
        }
        for (k, v) in &self.manifest.workflows {
            cfg.custom_commands.insert(k.clone(), v.clone());
        }
        cfg
    }
}

pub fn discover_manifest(start_dir: &Path) -> Option<PathBuf> {
    let start = start_dir
        .canonicalize()
        .unwrap_or_else(|_| start_dir.to_path_buf());
    let mut current = if start.is_file() {
        start.parent()?.to_path_buf()
    } else {
        start
    };

    loop {
        let candidate = current.join(MANIFEST_FILE);
        if candidate.is_file() {
            return Some(candidate);
        }
        if current.join(".git").exists() {
            return None;
        }
        if !current.pop() {
            return None;
        }
    }
}

pub fn load_project_manifest(
    start_dir: &Path,
    explicit_manifest: Option<&Path>,
) -> Result<LoadedManifest, String> {
    if let Some(path) = explicit_manifest {
        if !path.is_file() {
            return Err(format!("Manifest file not found: {}", path.display()));
        }
        let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let root_dir = canon
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let manifest = load_manifest_recursive(&canon, &mut Vec::new())?;
        return Ok(LoadedManifest {
            root_dir,
            manifest_path: Some(canon),
            manifest,
        });
    }

    if let Some(found) = discover_manifest(start_dir) {
        let root_dir = found
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| start_dir.to_path_buf());
        let manifest = load_manifest_recursive(&found, &mut Vec::new())?;
        Ok(LoadedManifest {
            root_dir,
            manifest_path: Some(found),
            manifest,
        })
    } else {
        let root_dir = start_dir
            .canonicalize()
            .unwrap_or_else(|_| start_dir.to_path_buf());
        Ok(LoadedManifest {
            root_dir,
            manifest_path: None,
            manifest: Manifest::default(),
        })
    }
}

fn load_manifest_recursive(path: &Path, stack: &mut Vec<PathBuf>) -> Result<Manifest, String> {
    let canon = path
        .canonicalize()
        .map_err(|e| format!("Failed to resolve manifest '{}': {}", path.display(), e))?;

    if stack.contains(&canon) {
        let chain: Vec<String> = stack
            .iter()
            .chain(std::iter::once(&canon))
            .map(|p| p.display().to_string())
            .collect();
        return Err(format!("Circular manifest extends detected: {}", chain.join(" -> ")));
    }

    stack.push(canon.clone());

    let raw = fs::read_to_string(&canon)
        .map_err(|e| format!("Failed to read '{}': {}", canon.display(), e))?;
    let current: Manifest = toml::from_str(&raw)
        .map_err(|e| format!("Failed to parse '{}': {}", canon.display(), e))?;

    let mut merged = Manifest::default();
    let parent_dir = canon.parent().unwrap_or_else(|| Path::new("."));

    if let Some(ref extends) = current.extends {
        for ext_rel in extends.as_list() {
            let ext_path = if Path::new(&ext_rel).is_absolute() {
                PathBuf::from(&ext_rel)
            } else {
                parent_dir.join(&ext_rel)
            };
            let base = load_manifest_recursive(&ext_path, stack)?;
            merged = merge_manifests(merged, base);
        }
    }

    merged = merge_manifests(merged, current);
    merged.extends = None;

    stack.pop();
    Ok(merged)
}

pub fn merge_manifests(mut base: Manifest, overlay: Manifest) -> Manifest {
    if overlay.project.name.is_some() {
        base.project.name = overlay.project.name;
    }
    if overlay.project.description.is_some() {
        base.project.description = overlay.project.description;
    }

    let mut seen_ignores: HashSet<String> = base.ignore.iter().cloned().collect();
    for item in overlay.ignore {
        if seen_ignores.insert(item.clone()) {
            base.ignore.push(item);
        }
    }

    for (k, v) in overlay.toolchain {
        base.toolchain.insert(k, v);
    }

    if let Some(ov_nc) = overlay.audit.no_comments {
        base.audit.no_comments = Some(match base.audit.no_comments {
            Some(mut b_nc) => {
                b_nc.enabled = ov_nc.enabled;
                if !ov_nc.include.is_empty() {
                    b_nc.include = ov_nc.include;
                }
                for ex in ov_nc.exclude {
                    if !b_nc.exclude.contains(&ex) {
                        b_nc.exclude.push(ex);
                    }
                }
                for pref in ov_nc.allow_prefixes {
                    if !b_nc.allow_prefixes.contains(&pref) {
                        b_nc.allow_prefixes.push(pref);
                    }
                }
                b_nc
            }
            None => ov_nc,
        });
    }

    for rule in overlay.audit.forbid {
        if let Some(pos) = base.audit.forbid.iter().position(|r| r.id == rule.id) {
            base.audit.forbid[pos] = rule;
        } else {
            base.audit.forbid.push(rule);
        }
    }

    for rule in overlay.audit.json_parity {
        if let Some(pos) = base.audit.json_parity.iter().position(|r| r.id == rule.id) {
            base.audit.json_parity[pos] = rule;
        } else {
            base.audit.json_parity.push(rule);
        }
    }

    for rule in overlay.audit.indent {
        if let Some(ref id) = rule.id
            && let Some(pos) = base
                .audit
                .indent
                .iter()
                .position(|r| r.id.as_deref() == Some(id.as_str()))
        {
            base.audit.indent[pos] = rule;
            continue;
        }
        base.audit.indent.push(rule);
    }

    for req in overlay.audit.require_files {
        if !base.audit.require_files.contains(&req) {
            base.audit.require_files.push(req);
        }
    }

    for rule in overlay.audit.max_file_lines {
        base.audit.max_file_lines.push(rule);
    }

    for (k, v) in overlay.tasks {
        base.tasks.insert(k, v);
    }

    for (k, v) in overlay.replace.rules {
        base.replace.rules.insert(k, v);
    }
    for (k, v) in overlay.replace.rulesets {
        base.replace.rulesets.insert(k, v);
    }

    for (k, v) in overlay.workflows {
        base.workflows.insert(k, v);
    }

    base
}
