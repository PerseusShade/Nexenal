use crate::manifest::{MANIFEST_FILE, TaskDef};
use crate::matcher::build_glob_set;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};

#[derive(Debug, Clone)]
pub struct DagPlan {
    pub tasks: BTreeMap<String, TaskDef>,
    pub topo_order: Vec<String>,
}

pub fn build_plan(
    all_tasks: &BTreeMap<String, TaskDef>,
    requested: &[String],
) -> Result<DagPlan, String> {
    let roots: Vec<String> = if requested.is_empty() {
        all_tasks
            .iter()
            .filter(|(_, def)| def.is_default())
            .map(|(name, _)| name.clone())
            .collect()
    } else {
        for req in requested {
            if !all_tasks.contains_key(req) {
                let avail: Vec<&str> = all_tasks.keys().map(String::as_str).collect();
                return Err(format!(
                    "Unknown task '{}'. Available tasks: [{}]",
                    req,
                    avail.join(", ")
                ));
            }
        }
        requested.to_vec()
    };

    let mut selected = BTreeMap::new();
    let mut queue = VecDeque::from(roots);

    while let Some(name) = queue.pop_front() {
        if selected.contains_key(&name) {
            continue;
        }
        let def = all_tasks
            .get(&name)
            .ok_or_else(|| format!("Unknown task dependency '{}'", name))?
            .clone();
        for dep in &def.depends_on {
            if !all_tasks.contains_key(dep) {
                return Err(format!(
                    "Task '{}' depends on unknown task '{}'",
                    name, dep
                ));
            }
            if !selected.contains_key(dep) {
                queue.push_back(dep.clone());
            }
        }
        selected.insert(name, def);
    }

    let topo_order = topological_sort(&selected)?;
    Ok(DagPlan {
        tasks: selected,
        topo_order,
    })
}

pub fn select_affected_tasks(
    all_tasks: &BTreeMap<String, TaskDef>,
    changed_files: &[String],
    requested: &[String],
) -> Result<Vec<String>, String> {
    let base_plan = build_plan(all_tasks, requested)?;
    if changed_files.is_empty() {
        return Ok(Vec::new());
    }

    let manifest_changed = changed_files
        .iter()
        .any(|f| f == MANIFEST_FILE || f.ends_with(&format!("/{}", MANIFEST_FILE)));
    if manifest_changed {
        return Ok(base_plan.tasks.keys().cloned().collect());
    }

    let mut affected = BTreeSet::new();
    let mut reverse_edges: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for (name, def) in &base_plan.tasks {
        for dep in &def.depends_on {
            reverse_edges
                .entry(dep.clone())
                .or_default()
                .push(name.clone());
        }

        if def.inputs.is_empty() {
            continue;
        }

        let glob_set = build_glob_set(&def.inputs)?;
        let hit = changed_files.iter().any(|f| {
            let norm = f.replace('\\', "/");
            glob_set.is_match(Path::new(&norm)) || glob_set.is_match(&norm)
        });
        if hit {
            affected.insert(name.clone());
        }
    }

    let mut queue: VecDeque<String> = affected.iter().cloned().collect();
    while let Some(node) = queue.pop_front() {
        if let Some(children) = reverse_edges.get(&node) {
            for child in children {
                if affected.insert(child.clone()) {
                    queue.push_back(child.clone());
                }
            }
        }
    }

    Ok(affected.into_iter().collect())
}

pub fn render_graph_ascii(plan: &DagPlan) -> String {
    if plan.tasks.is_empty() {
        return "DAG [empty]\n".to_string();
    }

    let mut levels: BTreeMap<String, usize> = BTreeMap::new();
    for name in &plan.topo_order {
        let lvl = plan
            .tasks
            .get(name)
            .map(|def| {
                def.depends_on
                    .iter()
                    .filter_map(|d| levels.get(d))
                    .max()
                    .map(|m| m + 1)
                    .unwrap_or(0)
            })
            .unwrap_or(0);
        levels.insert(name.clone(), lvl);
    }

    let mut by_level: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for (name, lvl) in &levels {
        by_level.entry(*lvl).or_default().push(name.clone());
    }

    let mut out = format!("DAG ({} task(s), {} stage(s)):\n", plan.tasks.len(), by_level.len());
    for (lvl, nodes) in by_level {
        out.push_str(&format!("  Stage {}:\n", lvl));
        for name in nodes {
            let def = &plan.tasks[&name];
            let kind = if let Some(ref b) = def.builtin {
                format!("builtin:{}", b)
            } else if def.is_cacheable() {
                "cached".to_string()
            } else {
                "shell".to_string()
            };
            if def.depends_on.is_empty() {
                out.push_str(&format!("    - {} [{}]\n", name, kind));
            } else {
                out.push_str(&format!(
                    "    - {} [{}] <- [{}]\n",
                    name,
                    kind,
                    def.depends_on.join(", ")
                ));
            }
        }
    }
    out
}

pub fn render_graph_mermaid(plan: &DagPlan) -> String {
    let mut out = String::from("flowchart LR\n");
    for name in &plan.topo_order {
        let id = mermaid_id(name);
        out.push_str(&format!("    {}[\"{}\"]\n", id, name));
    }
    for name in &plan.topo_order {
        let def = &plan.tasks[name];
        let to_id = mermaid_id(name);
        for dep in &def.depends_on {
            let from_id = mermaid_id(dep);
            out.push_str(&format!("    {} --> {}\n", from_id, to_id));
        }
    }
    out
}

fn mermaid_id(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

fn topological_sort(tasks: &BTreeMap<String, TaskDef>) -> Result<Vec<String>, String> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Mark {
        Visiting,
        Visited,
    }

    fn dfs(
        node: &str,
        tasks: &BTreeMap<String, TaskDef>,
        marks: &mut HashMap<String, Mark>,
        stack: &mut Vec<String>,
        order: &mut Vec<String>,
    ) -> Result<(), String> {
        marks.insert(node.to_string(), Mark::Visiting);
        stack.push(node.to_string());

        if let Some(def) = tasks.get(node) {
            for dep in &def.depends_on {
                match marks.get(dep) {
                    Some(Mark::Visiting) => {
                        let start = stack.iter().position(|s| s == dep).unwrap_or(0);
                        let mut cycle: Vec<String> = stack[start..].to_vec();
                        cycle.push(dep.clone());
                        return Err(format!(
                            "Circular task dependency detected: {}",
                            cycle.join(" -> ")
                        ));
                    }
                    Some(Mark::Visited) => {}
                    None => dfs(dep, tasks, marks, stack, order)?,
                }
            }
        }

        stack.pop();
        marks.insert(node.to_string(), Mark::Visited);
        order.push(node.to_string());
        Ok(())
    }

    let mut marks = HashMap::new();
    let mut stack = Vec::new();
    let mut order = Vec::with_capacity(tasks.len());

    for name in tasks.keys() {
        if !marks.contains_key(name) {
            dfs(name, tasks, &mut marks, &mut stack, &mut order)?;
        }
    }

    Ok(order)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeOutcome {
    Success,
    Failed,
    Skipped,
}

struct SchedulerState<R> {
    remaining_deps: BTreeMap<String, usize>,
    dependents: BTreeMap<String, Vec<String>>,
    ready: VecDeque<String>,
    results: BTreeMap<String, R>,
    outcomes: BTreeMap<String, NodeOutcome>,
    dep_hashes: BTreeMap<String, String>,
    in_flight: usize,
    total: usize,
    aborted: bool,
}

pub fn execute_dag<R, F>(
    plan: &DagPlan,
    jobs: usize,
    keep_going: bool,
    runner: F,
) -> BTreeMap<String, R>
where
    R: Send,
    F: Fn(&str, &TaskDef, &BTreeMap<String, String>, bool) -> (NodeOutcome, Option<String>, R) + Sync,
{
    let total = plan.tasks.len();
    if total == 0 {
        return BTreeMap::new();
    }

    let worker_count = jobs.max(1).min(total);
    let mut remaining_deps = BTreeMap::new();
    let mut dependents: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut ready = VecDeque::new();

    for (name, def) in &plan.tasks {
        let unique_deps: BTreeSet<&String> = def.depends_on.iter().collect();
        remaining_deps.insert(name.clone(), unique_deps.len());
        if unique_deps.is_empty() {
            ready.push_back(name.clone());
        }
        for dep in unique_deps {
            dependents
                .entry(dep.clone())
                .or_default()
                .push(name.clone());
        }
    }

    let shared = Arc::new((
        Mutex::new(SchedulerState {
            remaining_deps,
            dependents,
            ready,
            results: BTreeMap::new(),
            outcomes: BTreeMap::new(),
            dep_hashes: BTreeMap::new(),
            in_flight: 0,
            total,
            aborted: false,
        }),
        Condvar::new(),
    ));

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let shared_ref = Arc::clone(&shared);
            let runner_ref = &runner;
            scope.spawn(move || loop {
                let next_job = {
                    let (lock, cvar) = &*shared_ref;
                    let mut st = lock.lock().unwrap();

                    loop {
                        if let Some(name) = st.ready.pop_front() {
                            st.in_flight += 1;
                            let def = plan.tasks.get(&name).unwrap().clone();
                            let dep_failed = st.aborted
                                || def.depends_on.iter().any(|d| {
                                    matches!(
                                        st.outcomes.get(d),
                                        Some(NodeOutcome::Failed | NodeOutcome::Skipped)
                                    )
                                });
                            let mut dep_hashes = BTreeMap::new();
                            for d in &def.depends_on {
                                if let Some(h) = st.dep_hashes.get(d) {
                                    dep_hashes.insert(d.clone(), h.clone());
                                }
                            }
                            break Some((name, def, dep_hashes, dep_failed));
                        }

                        if st.outcomes.len() >= st.total || (st.in_flight == 0 && st.ready.is_empty())
                        {
                            break None;
                        }

                        st = cvar.wait(st).unwrap();
                    }
                };

                let Some((name, def, dep_hashes, should_skip)) = next_job else {
                    break;
                };

                let (outcome, hash_opt, result) =
                    runner_ref(&name, &def, &dep_hashes, should_skip);

                let (lock, cvar) = &*shared_ref;
                let mut st = lock.lock().unwrap();
                st.in_flight -= 1;
                st.outcomes.insert(name.clone(), outcome);
                st.results.insert(name.clone(), result);
                if let Some(h) = hash_opt {
                    st.dep_hashes.insert(name.clone(), h);
                }
                if outcome == NodeOutcome::Failed && !keep_going {
                    st.aborted = true;
                }

                if let Some(children) = st.dependents.get(&name).cloned() {
                    for child in children {
                        if let Some(cnt) = st.remaining_deps.get_mut(&child) {
                            *cnt = cnt.saturating_sub(1);
                            if *cnt == 0 {
                                st.ready.push_back(child);
                            }
                        }
                    }
                }
                cvar.notify_all();
            });
        }
    });

    let (lock, _) = Arc::try_unwrap(shared).ok().unwrap();
    lock.into_inner().unwrap().results
}
