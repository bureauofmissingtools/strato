//! Compare helper migrations on the analyzed project graph.
//!
//! The first traversal identifies candidates. After each proposed change we
//! search the affected entry groups again, since removing the shortest route
//! can reveal another route to the same operation.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use serde::Serialize;

use crate::{
    AnalysisError, AnalysisOptions, AnalysisRun,
    coverage::Coverage,
    discovery::DiscoverError,
    graph::{CallGraph, NodeId},
    policy::Filter,
    propagator::{BlockingReason, RouteIndex, SourceContext},
    reporter::{
        Diagnostic, ReportChainLink, ReportContext, ReportInput, ReportWarning, chain_entry,
        diagnostic_for_reason, report_warnings,
    },
    with_analysis,
};

/// Impact data for one analysis. Counts refer to the selected, unsuppressed findings.
#[derive(Debug, Serialize)]
pub struct ImpactOutput {
    /// Version of the impact JSON schema.
    pub version: &'static str,
    /// Process status. Findings themselves never fail a planning run.
    pub exit_code: i32,
    /// Original inventory, analysis gaps and suppression counts.
    pub coverage: Coverage,
    /// Recoverable errors from this analysis.
    pub warnings: Vec<ReportWarning>,
    /// Scope before any simulated changes.
    pub summary: ImpactSummary,
    /// Independent simulations, ordered by entries cleared, reach, then removals.
    pub helpers: Vec<HelperImpact>,
    /// Ordered, cumulative simulations requested by the user.
    pub plan: Vec<PlanStep>,
}

/// Coverage of the original ungrouped explanations.
#[derive(Debug, Default, Serialize)]
pub struct ImpactSummary {
    /// Distinct async entry definitions with findings.
    pub entries: usize,
    /// Reported paths, including multiple interventions in one caller.
    pub findings: usize,
    /// Distinct terminal call sites and targets.
    pub terminal_sites: usize,
    /// Paths with no synchronous first-party helper.
    pub findings_without_helper: usize,
    /// Paths involving module initialization.
    pub module_findings: usize,
}

/// Projected effect of moving a single helper's blocking work off the event loop.
#[derive(Debug, Serialize)]
pub struct HelperImpact {
    /// Qualified name of the helper.
    pub name: String,
    /// Project-relative definition selector.
    pub location: String,
    /// Entries with a reported route through this helper.
    pub affected: usize,
    /// Entries with no remaining finding after searching alternate routes.
    pub cleared: usize,
    /// Findings eliminated by this change.
    pub removed: usize,
    /// Total findings left in the selected scope.
    pub remaining: usize,
    /// Original findings through this helper involving module initialization.
    pub via_module: usize,
}

/// Cumulative result after adding the named helper to the plan.
#[derive(Debug, Serialize)]
pub struct PlanStep {
    /// Qualified name of the added helper.
    pub name: String,
    /// Project-relative definition selector.
    pub location: String,
    /// Additional async entries cleared at this step.
    pub newly_cleared: usize,
    /// Distinct entries whose original explanations touch any selected helper.
    pub affected: usize,
    /// Total entries cleared so far.
    pub cleared: usize,
    /// Total findings eliminated so far.
    pub removed: usize,
    /// Total findings remaining in the selected scope.
    pub remaining: usize,
    /// One surviving chain from an affected entry, or empty when none remain.
    pub remaining_example: Vec<String>,
}

fn invalid(message: impl Into<String>) -> AnalysisError {
    DiscoverError::Config {
        message: message.into(),
    }
    .into()
}

/// Rank fixes and evaluate a sequence of project-relative `file:line` definitions.
/// Analysis honors file selection, baselines, waivers and coverage gates.
/// A fix simulates cutting all paths through that synchronous definition.
/// Always recheck the edited source to verify that the change has this effect.
pub fn analyze_impact(
    paths: &[impl AsRef<Path>],
    options: &AnalysisOptions,
    fixes: &[String],
) -> Result<ImpactOutput, AnalysisError> {
    if options.write_baseline.is_some() {
        return Err(invalid("Use strato check to write a baseline"));
    }
    with_analysis(paths, options, |run| analyze(run, fixes))
}

/// Independent projections for the synchronous definitions shown in a check summary.
pub type Projections = BTreeMap<ReportChainLink, HelperImpact>;

/// Check once, then score the chosen text candidates on the same graph. Selection
/// runs after grouping and suppressions. Simulations cannot change the check gate.
pub fn check_with_impact(
    paths: &[impl AsRef<Path>],
    options: &AnalysisOptions,
    select: impl FnOnce(&[Diagnostic]) -> BTreeSet<ReportChainLink>,
) -> Result<(crate::AnalysisOutput, Projections), AnalysisError> {
    check_in_session(None, paths, options, select)
}

/// Check with optional reusable ty state. Passing no session runs a one-shot check.
pub fn check_in_session(
    session: Option<&mut crate::AnalysisSession>,
    paths: &[impl AsRef<Path>],
    options: &AnalysisOptions,
    select: impl FnOnce(&[Diagnostic]) -> BTreeSet<ReportChainLink>,
) -> Result<(crate::AnalysisOutput, Projections), AnalysisError> {
    check_discovered(
        session,
        crate::discovery::discover_paths(paths, options)?,
        paths,
        options,
        select,
    )
}

/// Check a discovery snapshot created with the same paths and options. This
/// lets a caller choose the execution strategy after seeing the source size.
pub fn check_discovered(
    session: Option<&mut crate::AnalysisSession>,
    manifest: crate::types::FileManifest,
    paths: &[impl AsRef<Path>],
    options: &AnalysisOptions,
    select: impl FnOnce(&[Diagnostic]) -> BTreeSet<ReportChainLink>,
) -> Result<(crate::AnalysisOutput, Projections), AnalysisError> {
    crate::with_session(session, manifest, options, |mut run| {
        let check = crate::check(&mut run, options, options.write_baseline.is_none(), paths)?;
        let diagnostics = &check.report.diagnostics;
        if check.output_format != crate::types::OutputFormat::Text || diagnostics.len() < 2 {
            return Ok((check, Projections::new()));
        }
        let candidates = select(diagnostics);
        if candidates.is_empty() {
            return Ok((check, Projections::new()));
        }
        let app_only = diagnostics
            .iter()
            .any(|d| d.context.source == SourceContext::Application);
        let selection = run.limited.then_some(&check.coverage.selected_files);
        let mut search = Search::new(run.input, run.filter, selection);
        let baseline = Baseline::collect(&mut search, app_only);
        let mut projections = Projections::new();
        for (&id, helper) in &baseline.helpers {
            if helper.entries.is_empty() {
                continue;
            }
            let name = &run.input.graph.nodes()[id.0].identity;
            let link = chain_entry(name, false, true, &search.context);
            if candidates.contains(&link) {
                projections.insert(link, baseline.project(&mut search, id, helper));
            }
        }
        Ok((check, projections))
    })
}

struct Helper {
    name: String,
    location: String,
    entries: BTreeSet<NodeId>,
    via_module: usize,
}

fn definitions(graph: &CallGraph, context: &ReportContext) -> BTreeMap<NodeId, Helper> {
    let mut helpers = BTreeMap::new();
    let mut locations = BTreeMap::<String, usize>::new();
    for node in graph.nodes() {
        if graph.dependencies.contains(&node.id)
            || node.is_async
            || node.qualified_name == "<module>"
        {
            continue;
        }
        let Some((name, site)) = context.definition(&node.identity) else {
            continue;
        };
        let location = format!("{}:{}", site.file, site.line);
        *locations.entry(location.clone()).or_default() += 1;
        helpers.insert(
            node.id,
            Helper {
                name: name.into(),
                location,
                entries: BTreeSet::new(),
                via_module: 0,
            },
        );
    }
    // Two lambdas can share a line. Emit a selector the user can pass back.
    for (&id, helper) in &mut helpers {
        if locations[&helper.location] > 1
            && let Some((_, site)) = context.definition(&graph.nodes()[id.0].identity)
        {
            helper.location = format!("{}:{}", helper.location, site.column);
        }
    }
    helpers
}

struct Search<'a> {
    input: ReportInput<'a, &'a str>,
    context: ReportContext,
    selected: Option<Vec<bool>>,
    routes: RouteIndex<'a>,
    filter: Filter,
}

impl<'a> Search<'a> {
    fn new(
        input: ReportInput<'a, &'a str>,
        filter: Filter,
        selection: Option<&BTreeSet<String>>,
    ) -> Self {
        let context = ReportContext::new(&input);
        let selected = context.selection(&input, selection);
        Self {
            input,
            context,
            selected,
            routes: RouteIndex::new(input.graph, input.propagation),
            filter,
        }
    }

    // Reuse check's exact policy for both the initial pass and any replacement
    // paths. Save the original counters before running any simulations.
    fn visit(
        &mut self,
        excluded: &BTreeSet<NodeId>,
        entries: Option<&BTreeSet<NodeId>>,
        mut accept: impl FnMut(NodeId, &BlockingReason),
    ) {
        let filtering = self.filter.active();
        self.routes.visit(
            excluded,
            entries,
            self.selected.as_deref(),
            |entry, reason| {
                if filtering
                    && !diagnostic_for_reason(entry, reason, &self.input, &self.context)
                        .is_some_and(|d| self.filter.include(&d))
                {
                    return;
                }
                accept(entry, reason);
            },
        );
    }
}

#[derive(Default)]
struct Baseline {
    summary: ImpactSummary,
    counts: BTreeMap<NodeId, usize>,
    helpers: BTreeMap<NodeId, Helper>,
}

impl Baseline {
    fn collect(search: &mut Search<'_>, app_only: bool) -> Self {
        let graph = search.input.graph;
        let mut data = Self {
            helpers: definitions(graph, &search.context),
            ..Self::default()
        };
        let mut sites = BTreeSet::new();
        let context = &search.context;
        let allowed = app_only.then(|| {
            graph
                .nodes()
                .iter()
                .filter(|node| {
                    node.is_async
                        && context.definition(&node.identity).is_some_and(|(_, site)| {
                            SourceContext::from_path(&site.file) == SourceContext::Application
                        })
                })
                .map(|node| node.id)
                .collect::<BTreeSet<_>>()
        });
        search.visit(&BTreeSet::new(), allowed.as_ref(), |entry, reason| {
            if allowed
                .as_ref()
                .is_some_and(|entries| !entries.contains(&entry))
            {
                return;
            }
            let Some(last) = reason.chain_links.last() else {
                return;
            };
            sites.insert((
                graph.node_id(&last.function_name),
                last.call_site_location,
                reason.root_cause,
            ));
            *data.counts.entry(entry).or_default() += 1;
            data.summary.findings += 1;
            // A project definition marked @blocking is the root itself.
            // It has no outgoing link, but can still be offloaded.
            let mut candidates = BTreeSet::new();
            let mut module = false;
            for id in reason
                .chain_links
                .iter()
                .filter_map(|link| graph.node_id(&link.function_name))
                .chain([reason.root_cause])
            {
                module |= graph.nodes()[id.0].qualified_name == "<module>";
                if data.helpers.contains_key(&id) {
                    candidates.insert(id);
                }
            }
            data.summary.module_findings += usize::from(module);
            data.summary.findings_without_helper += usize::from(candidates.is_empty());
            for id in candidates {
                let helper = data.helpers.get_mut(&id).expect("indexed definition");
                helper.entries.insert(entry);
                helper.via_module += usize::from(module);
            }
        });
        data.summary.terminal_sites = sites.len();
        data.summary.entries = data.counts.len();
        data
    }

    fn simulate(
        &self,
        search: &mut Search<'_>,
        excluded: &BTreeSet<NodeId>,
        affected: &BTreeSet<NodeId>,
        example: bool,
    ) -> Projection {
        let mut survivors = BTreeSet::new();
        let mut count = 0;
        let mut sample = None;
        search.visit(excluded, Some(affected), |entry, reason| {
            if affected.contains(&entry) {
                survivors.insert(entry);
                count += 1;
                if example && sample.is_none() {
                    sample = Some(reason.clone());
                }
            }
        });
        let before: usize = affected.iter().map(|id| self.counts[id]).sum();
        let mut remaining_example = Vec::new();
        if let Some(reason) = sample {
            for link in reason.chain_links {
                if let Some((name, site)) = search.context.definition(&link.function_name) {
                    let selector = search
                        .input
                        .graph
                        .node_id(&link.function_name)
                        .and_then(|id| self.helpers.get(&id))
                        .map_or_else(
                            || format!("{}:{}", site.file, site.line),
                            |h| h.location.clone(),
                        );
                    remaining_example.push(format!("{name} ({selector})"));
                }
            }
            remaining_example.push(
                search.input.graph.nodes()[reason.root_cause.0]
                    .qualified_name
                    .clone(),
            );
        }
        Projection {
            cleared: affected.len() - survivors.len(),
            removed: before.saturating_sub(count),
            remaining: self.summary.findings - before + count,
            remaining_example,
        }
    }

    fn project(&self, search: &mut Search<'_>, id: NodeId, h: &Helper) -> HelperImpact {
        let p = self.simulate(search, &BTreeSet::from([id]), &h.entries, false);
        HelperImpact {
            name: h.name.clone(),
            location: h.location.clone(),
            affected: h.entries.len(),
            cleared: p.cleared,
            removed: p.removed,
            remaining: p.remaining,
            via_module: h.via_module,
        }
    }

    fn ranking(&self, search: &mut Search<'_>) -> Vec<HelperImpact> {
        let mut rows = Vec::new();
        for (&id, h) in &self.helpers {
            if h.entries.is_empty() {
                continue;
            }
            rows.push(self.project(search, id, h));
        }
        rows.sort_by(|a, b| {
            let scores = |r: &HelperImpact| Reverse((r.cleared, r.affected, r.removed));
            scores(a)
                .cmp(&scores(b))
                .then_with(|| a.location.cmp(&b.location))
                .then_with(|| a.name.cmp(&b.name))
        });
        rows
    }

    fn plan(
        &self,
        search: &mut Search<'_>,
        fixes: &[String],
    ) -> Result<Vec<PlanStep>, AnalysisError> {
        let mut plan = Vec::new();
        let mut excluded = BTreeSet::new();
        let mut affected = BTreeSet::new();
        let mut previous = 0;
        for fix in fixes {
            let selector = fix.strip_prefix("./").unwrap_or(fix);
            let mut matches = self.helpers.iter().filter(|(_, h)| h.location == selector);
            let Some((&id, h)) = matches.next() else {
                return Err(invalid(format!(
                    "Unknown synchronous helper '{fix}'. Use a project-relative definition from strato check --impact (FILE:LINE)"
                )));
            };
            if matches.next().is_some() {
                return Err(invalid(format!("Ambiguous helper '{fix}'")));
            }
            if !excluded.insert(id) {
                return Err(invalid(format!("Duplicate helper '{fix}'")));
            }
            affected.extend(&h.entries);
            let p = self.simulate(search, &excluded, &affected, true);
            plan.push(PlanStep {
                name: h.name.clone(),
                location: h.location.clone(),
                newly_cleared: p.cleared.saturating_sub(previous),
                affected: affected.len(),
                cleared: p.cleared,
                removed: p.removed,
                remaining: p.remaining,
                remaining_example: p.remaining_example,
            });
            previous = p.cleared;
        }
        Ok(plan)
    }
}

struct Projection {
    cleared: usize,
    removed: usize,
    remaining: usize,
    remaining_example: Vec<String>,
}

fn analyze(run: AnalysisRun<'_>, fixes: &[String]) -> Result<ImpactOutput, AnalysisError> {
    let AnalysisRun {
        input,
        config,
        filter,
        mut coverage,
        limited,
    } = run;
    let mut search = Search::new(input, filter, limited.then_some(&coverage.selected_files));
    let baseline = Baseline::collect(&mut search, false);
    let warnings = report_warnings(&input);
    coverage.waived = search.filter.waived;
    coverage.baselined = search.filter.baselined;
    coverage.findings = baseline.summary.findings;
    let exit_code = coverage.evaluate_policy(config, &warnings, false);
    let plan = baseline.plan(&mut search, fixes)?;
    let helpers = baseline.ranking(&mut search);
    Ok(ImpactOutput {
        version: "1.0",
        exit_code,
        coverage,
        warnings,
        summary: baseline.summary,
        helpers,
        plan,
    })
}
