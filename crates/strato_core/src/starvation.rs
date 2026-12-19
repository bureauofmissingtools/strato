//! Experimental detection of loops that may monopolize the event loop.
//! This pass needs the resolved graph, but is independent of blocking roots.
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

use camino::Utf8PathBuf;
use serde::Serialize;
use strato_ty_adapter::facade::starvation::{Body, Bound, Loop};

use crate::{
    AnalysisError, AnalysisOptions, ProjectGraph,
    coverage::Coverage,
    discovery::DiscoverError,
    graph::{BlockingStatus, EdgeKind, NodeId},
    parser::{convert_location, utf8_path},
    prepare_project,
    reporter::{ReportWarning, relative_path, sorted_warnings},
    types::{AnalysisWarning, BlockingCategory, SourceLocation, definition_key},
};

/// The starvation command's independent JSON format.
#[derive(Serialize)]
pub struct Report {
    /// Format version.
    pub version: &'static str,
    /// Potential stalls, one representative route per loop.
    pub diagnostics: Vec<Finding>,
    /// Lower-priority loops omitted by the high-only filter.
    pub filtered: usize,
    /// Gaps in analysis.
    pub warnings: Vec<ReportWarning>,
    /// Source inventory and policy results.
    pub coverage: Coverage,
    /// Exit status after applying project policy.
    pub exit_code: i32,
}

/// Review priority, independent of configured diagnostic severity.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    /// A strong repeated-work signal warrants measurement first.
    High,
    /// Inspect the expected input size and frequency.
    Medium,
    /// Lower-confidence or atypical execution context.
    Low,
}

/// Evidence for a potentially long uninterrupted run.
#[derive(Serialize)]
pub struct Finding {
    /// Rule identifier.
    pub code: &'static str,
    /// Project-relative loop location.
    pub file: String,
    /// One-based line.
    pub line: usize,
    /// One-based Unicode column.
    pub column: usize,
    /// Why the loop warrants review.
    pub kind: &'static str,
    /// Review order based on the work and its context.
    pub priority: Priority,
    /// Reasons for this priority.
    pub evidence: Vec<&'static str>,
    /// One example filesystem operation per repeated call that can reach one.
    pub file_operations: BTreeSet<String>,
    /// Size of a literal range, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iterations: Option<u64>,
    /// Definitions from coroutine to loop owner.
    pub chain: Vec<Definition>,
    /// Directly awaited coroutine bodies without a potential suspension.
    pub immediate_awaits: BTreeSet<String>,
    /// Resolved synchronous functions called directly from the repeated region.
    pub repeated_calls: BTreeSet<String>,
}

/// A function definition in a finding.
#[derive(Clone, Serialize)]
pub struct Definition {
    /// Lexical function name.
    pub function: String,
    /// Project-relative path.
    pub file: String,
    /// One-based definition line.
    pub line: usize,
}

/// Analyze loops in coroutines and their synchronous callees. Blocking
/// baselines have no starvation identities and cannot suppress these results.
pub fn analyze(
    paths: &[impl AsRef<Path>],
    options: &AnalysisOptions,
) -> Result<Report, AnalysisError> {
    analyze_filtered(paths, options, false)
}

/// Optionally restrict findings to high priority before evaluating project policy.
pub fn analyze_filtered(
    paths: &[impl AsRef<Path>],
    options: &AnalysisOptions,
    high_only: bool,
) -> Result<Report, AnalysisError> {
    if options.baseline.is_some() || options.write_baseline.is_some() {
        return Err(DiscoverError::Config {
            message: "Blocking baselines do not apply to starvation findings".into(),
        }
        .into());
    }
    let (project, summaries) = prepare_project(paths, options, |_, parsed, warnings| {
        let mut files = BTreeMap::new();
        for file in parsed.facade.files().into_iter().filter(|f| !f.is_stub()) {
            let path = utf8_path(file.path());
            match parsed.facade.loop_facts(file.id()) {
                Ok(bodies) => {
                    files.insert(path, bodies);
                }
                Err(error) => warnings.push(AnalysisWarning::Adapter {
                    path: Some(path),
                    error: error.to_string(),
                }),
            }
        }
        Ok(files)
    })?;
    let functions = functions(&project, summaries);
    let mut diagnostics = findings(&functions);
    let total = diagnostics.len();
    if high_only {
        diagnostics.retain(|d| d.priority == Priority::High);
    }
    diagnostics.sort_by(|a, b| {
        (a.priority, &a.file, a.line, a.column).cmp(&(b.priority, &b.file, b.line, b.column))
    });
    let config = &project.manifest.config;
    let warnings = sorted_warnings(&project.warnings, &config.root);
    let mut coverage = project.coverage;
    coverage.findings = diagnostics.len();
    let exit_code = coverage.evaluate_policy(config, &warnings, true);
    Ok(Report {
        version: "1.0",
        filtered: total - diagnostics.len(),
        diagnostics,
        warnings,
        coverage,
        exit_code,
    })
}

struct Function {
    definition: Definition,
    selected: bool,
    is_async: bool,
    is_method: bool,
    body: Body,
    positions: BTreeMap<u32, (usize, usize)>,
    calls: BTreeMap<SourceLocation, Option<NodeId>>,
    file_calls: BTreeMap<SourceLocation, String>,
    guarded: BTreeSet<SourceLocation>,
}

type Functions = BTreeMap<NodeId, Function>;

fn functions(
    project: &ProjectGraph,
    mut summaries: BTreeMap<Utf8PathBuf, BTreeMap<u32, Body>>,
) -> Functions {
    let mut result = Functions::new();
    for file in &project.manifest.files {
        let path = &file.path;
        let relative = relative_path(path, &project.manifest.config.root);
        let (Some(syntax), Some(bodies)) =
            (project.syntax_by_path.get(path), summaries.get_mut(path))
        else {
            continue;
        };
        if !project.coverage.analyzed_files.contains(&relative) {
            continue;
        }
        let starts: Vec<_> = std::iter::once(0)
            .chain(file.source.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        let position = |offset: u32| {
            let offset = offset as usize;
            let line = starts.partition_point(|&i| i <= offset);
            (
                line,
                file.source[starts[line - 1]..offset].chars().count() + 1,
            )
        };
        let classes: BTreeSet<_> = syntax
            .classes
            .iter()
            .map(|c| c.qualified_name.as_str())
            .collect();
        for decl in &syntax.functions {
            let Some(body) = bodies.remove(&decl.location.start) else {
                continue;
            };
            let Some(id) = project.graph.node_id(&definition_key(path, decl)) else {
                continue;
            };
            let definition = Definition {
                function: decl.qualified_name.clone(),
                file: relative.clone(),
                line: position(decl.location.start).0,
            };
            let positions = body
                .loops
                .iter()
                .map(|l| (l.start, position(l.start)))
                .collect();
            result.insert(
                id,
                Function {
                    definition,
                    positions,
                    body,
                    selected: project.manifest.selected_paths.contains(path),
                    is_async: decl.is_async,
                    is_method: decl
                        .qualified_name
                        .rsplit_once('.')
                        .is_some_and(|(owner, _)| classes.contains(owner)),
                    calls: BTreeMap::new(),
                    file_calls: BTreeMap::new(),
                    guarded: BTreeSet::new(),
                },
            );
        }
    }

    for edge in project.graph.edges() {
        if !edge.protected
            && !edge.in_executor
            && edge.via.is_none()
            && matches!(
                edge.kind,
                EdgeKind::DirectCall | EdgeKind::MethodCall | EdgeKind::SuperCall
            )
        {
            // Conditional dispatch cannot prove the absence of a checkpoint.
            // Leave a site unknown if any alternative needs argument facts,
            // has an opaque body, or resolves to a different implementation.
            let target = (strato_ty_adapter::predicates::only_opaque(&edge.conditions)
                && result.contains_key(&edge.to))
            .then_some(edge.to);
            if let Some(caller) = result.get_mut(&edge.from) {
                if !edge.conditions.is_empty() && target.is_some() {
                    caller.guarded.insert(edge.location);
                }
                caller
                    .calls
                    .entry(edge.location)
                    .and_modify(|prior| {
                        if *prior != target {
                            *prior = None;
                        }
                    })
                    .or_insert(target);
            }
        }
    }
    mark_file_calls(project, &mut result);
    result
}

// Propagate a single representative filesystem operation over resolved inline
// calls, ignoring executor and ambiguous routes. Tarjan visits sinks first.
fn mark_file_calls(project: &ProjectGraph, functions: &mut Functions) {
    let graph = &project.graph;
    let db = &project.manifest.blocking_database;
    let mut outgoing = vec![vec![]; graph.nodes().len()];
    let mut file: Vec<_> = graph
        .nodes()
        .iter()
        .map(|node| {
            if node.blocking_status != BlockingStatus::KnownBlocking {
                return None;
            }
            let name = db.canonical_name(graph.database_name(node.id))?;
            (db.entries[name].category == BlockingCategory::FileIo).then_some(name)
        })
        .collect();
    for edge in graph.edges() {
        if edge.protected
            || edge.in_executor
            || edge.via.is_some()
            || !strato_ty_adapter::predicates::only_opaque(&edge.conditions)
            || graph.nodes()[edge.from.0].blocking_status == BlockingStatus::KnownNonBlocking
        {
            continue;
        }
        let Some(caller) = functions.get(&edge.from) else {
            continue;
        };
        if file[edge.to.0].is_some() || caller.calls.get(&edge.location) == Some(&Some(edge.to)) {
            outgoing[edge.from.0].push(edge);
        }
    }
    for component in crate::propagator::components(&outgoing) {
        let example = component
            .iter()
            .find_map(|id| file[id.0].or_else(|| outgoing[id.0].iter().find_map(|e| file[e.to.0])));
        if let Some(name) = example {
            for id in component {
                file[id.0] = Some(name);
            }
        }
    }
    for (id, func) in functions {
        for edge in &outgoing[id.0] {
            if let Some(name) = file[edge.to.0] {
                func.file_calls.insert(edge.location, name.to_owned());
            }
        }
    }
}

impl Function {
    fn checkpoints(&self) -> impl Iterator<Item = Option<NodeId>> + '_ {
        self.body.checkpoints.iter().map(|site| {
            self.calls
                .get(&convert_location((*site)?))
                .copied()
                .flatten()
        })
    }
}

// Discharge a plain coroutine only after all its awaited calls have been
// discharged. A cycle, unknown target or implicit suspension keeps at least
// one pending dependency. Each dependency is examined at most once.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Dispatch {
    Direct,
    Method,
    Placeholder,
}

fn immediate(functions: &Functions) -> BTreeMap<NodeId, Dispatch> {
    let mut pending = BTreeMap::new();
    let mut waiting = BTreeMap::<_, Vec<_>>::new();
    let mut ready = Vec::new();
    for (&id, f) in functions {
        if f.body.plain_coroutine {
            let count = f.body.checkpoints.len();
            if count == 0 {
                ready.push(id);
            }
            let dispatch = if f.body.placeholder {
                Dispatch::Placeholder
            } else if f.is_method {
                Dispatch::Method
            } else {
                Dispatch::Direct
            };
            pending.insert(id, (count, dispatch));
            for target in f.checkpoints().flatten() {
                waiting.entry(target).or_default().push(id);
            }
        }
    }
    let mut done = BTreeMap::new();
    while let Some(id) = ready.pop() {
        let dispatch = pending[&id].1;
        done.insert(id, dispatch);
        for caller in waiting.remove(&id).unwrap_or_default() {
            let (count, risk) = pending.get_mut(&caller).expect("indexed caller");
            *risk = (*risk).max(dispatch);
            *count -= 1;
            if *count == 0 {
                ready.push(caller);
            }
        }
    }
    done
}

// Multi-source BFS. Keep a second route for a node reached through a selected
// file so a shorter route outside the selection cannot hide it.
fn findings(functions: &Functions) -> Vec<Finding> {
    let immediate = immediate(functions);
    let mut queue = VecDeque::new();
    let mut parents = BTreeMap::new();
    for (&id, f) in functions {
        if f.is_async {
            let state = (id, f.selected);
            queue.push_back(state);
            parents.insert(state, None);
        }
    }
    let mut results = Vec::new();
    while let Some(state @ (id, selected)) = queue.pop_front() {
        let f = &functions[&id];
        for (site, target) in &f.calls {
            let Some(target) = *target else { continue };
            let next = (target, selected || functions[&target].selected);
            if let std::collections::btree_map::Entry::Vacant(slot) = parents.entry(next) {
                slot.insert(Some((state, f.guarded.contains(site))));
                queue.push_back(next);
            }
        }
        if !selected || f.body.loops.is_empty() {
            continue;
        }
        let checkpoints = f.checkpoints().collect::<Vec<_>>();
        for region in &f.body.loops {
            let Some((mut finding, dispatch)) = candidate(
                functions,
                f,
                region,
                &checkpoints[region.checkpoints.clone()],
                &immediate,
            ) else {
                continue;
            };
            let at = |start| SourceLocation { start, end: start };
            let mut guarded = f
                .guarded
                .range(at(region.body.start)..at(region.body.end))
                .next()
                .is_some();
            let mut step = Some(state);
            while let Some(key) = step {
                finding.chain.push(functions[&key.0].definition.clone());
                step = parents[&key].map(|(parent, conditional)| {
                    guarded |= conditional;
                    parent
                });
            }
            finding.chain.reverse();
            finding.rank(region, dispatch);
            if guarded {
                finding
                    .evidence
                    .push("A branch controls whether a call on this route runs.");
            }
            results.push(finding);
        }
    }
    results
}

fn candidate(
    functions: &Functions,
    f: &Function,
    region: &Loop,
    checkpoints: &[Option<NodeId>],
    immediate: &BTreeMap<NodeId, Dispatch>,
) -> Option<(Finding, Dispatch)> {
    let mut immediate_awaits = BTreeSet::new();
    let mut dispatch = Dispatch::Direct;
    for &target in checkpoints {
        let target = target?;
        dispatch = dispatch.max(*immediate.get(&target)?);
        immediate_awaits.insert(functions[&target].definition.function.clone());
    }
    let at = |start| SourceLocation { start, end: start };
    let repeated_calls = f
        .calls
        .range(at(region.body.start)..at(region.body.end))
        .filter_map(|(_, target)| {
            let helper = &functions[&(*target)?];
            (!helper.is_async).then(|| helper.definition.function.clone())
        })
        .collect::<BTreeSet<_>>();
    let (kind, iterations) = match region.bound {
        Bound::Busy => ("busy_loop", None),
        Bound::Range(n) => ("large_range", Some(n)),
        Bound::Input => {
            // Unknown input size alone is weak evidence. Require a repeated
            // resolved project call, never just an unresolved expression.
            if immediate_awaits.is_empty() && repeated_calls.is_empty() {
                return None;
            }
            ("input_loop", None)
        }
    };
    let (line, column) = f.positions[&region.start];
    Some((
        Finding {
            code: "STARVATION001",
            file: f.definition.file.clone(),
            line,
            column,
            kind,
            priority: Priority::Medium,
            evidence: Vec::new(),
            file_operations: f
                .file_calls
                .range(at(region.body.start)..at(region.body.end))
                .map(|(_, name)| name.clone())
                .collect(),
            iterations,
            chain: Vec::new(),
            immediate_awaits,
            repeated_calls,
        },
        dispatch,
    ))
}

impl Finding {
    fn rank(&mut self, region: &Loop, dispatch: Dispatch) {
        let reasons = &mut self.evidence;
        if matches!(region.bound, Bound::Busy) && region.handled {
            reasons.push("An enclosing handler can end the loop on an exception.");
        }
        if self.chain.iter().any(|d| {
            d.file
                .split(['/', '\\'])
                .any(|part| matches!(part.trim_start_matches('_'), "trio" | "trio.py"))
        }) {
            reasons.push("The path suggests a different async backend.");
        }
        if self.chain.iter().any(|d| {
            d.function.split('.').any(|part| {
                matches!(
                    part.trim_matches('_'),
                    "init"
                        | "setup"
                        | "startup"
                        | "shutdown"
                        | "configure"
                        | "teardown"
                        | "close"
                        | "aclose"
                )
            })
        }) {
            reasons.push("The route suggests setup or teardown work.");
        }
        if dispatch == Dispatch::Placeholder {
            reasons
                .push("An awaited definition is empty or only raises. Check the implementation.");
        }
        let lower = !reasons.is_empty();
        if dispatch == Dispatch::Method {
            reasons.push("A method in the await chain may be overridden and suspend.");
        }
        let before = reasons.len();
        if matches!(region.bound, Bound::Busy) && !region.handled {
            reasons.push("The loop has no visible way to stop.");
        } else if matches!(region.bound, Bound::Range(_)) {
            reasons.push("A literal range has at least 10,000 iterations.");
        }
        if !self.file_operations.is_empty() {
            reasons.push("A repeated call can reach synchronous filesystem work.");
        }
        if region.nested_scans > 0 {
            reasons.push(
                "An inner loop or comprehension can scan another collection on each iteration.",
            );
        }
        if region.list_writes > 1 {
            reasons.push("Multiple list writes can accumulate results on every iteration.");
        }
        self.priority = if lower {
            Priority::Low
        } else if reasons.len() > before {
            Priority::High
        } else if dispatch == Dispatch::Method {
            Priority::Low
        } else {
            reasons.push("Check the size of the input and how often this route runs.");
            Priority::Medium
        };
    }
}
