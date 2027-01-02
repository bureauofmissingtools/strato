//! Deterministic diagnostic reporting from propagated blocking facts.

use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
};

use camino::{Utf8Path, Utf8PathBuf};
use hashbrown::{HashMap, HashSet};
use serde::Serialize;
use serde_json::Value;

use crate::{
    context::{ContextIndex, ExecutionContext},
    graph::{CallGraph, EdgeKind, NodeId},
    propagator::{BlockingReason, ChainLink, PropagationResult, ReportFiles},
    types::{
        AnalysisWarning, BlockingDatabase, DiagnosticSeverity, FileKind, FileSyntax, SourceLocation,
    },
};

/// JSON schema version emitted by the core reporter.
pub const REPORT_VERSION: &str = "2.0";

/// Complete deterministic JSON-facing report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    /// Output schema version.
    pub version: &'static str,
    /// Blocking diagnostics in deterministic order.
    pub diagnostics: Vec<Diagnostic>,
    /// Recoverable analysis warnings in deterministic order.
    pub warnings: Vec<ReportWarning>,
}

impl Report {
    /// Serialize this report as a JSON value.
    #[must_use]
    pub fn to_json_value(&self) -> Value {
        serde_json::to_value(self).expect("report serialization is infallible")
    }
}

/// Static evidence on the representative chain, separate from severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Confidence {
    /// Whether a modeled condition still needs runtime confirmation.
    pub level: ConfidenceLevel,
    /// Human explanation of the evidence.
    pub reason: &'static str,
}

/// Strength of the available static evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfidenceLevel {
    /// A guard, cache or iteration can prevent the call.
    Conditional,
    /// Resolved path with no outstanding modeled branch condition.
    High,
}

fn confidence(chain: &[ChainLink], context: ExecutionContext) -> Confidence {
    let reason = if context.cached {
        "This path may only run on a cache miss or first import."
    } else if chain.iter().any(|link| link.conditional) {
        "A branch depends on a value the analyzer could not establish."
    } else if context.repeated {
        "Execution depends on entering a loop or consuming a comprehension."
    } else {
        return Confidence {
            level: ConfidenceLevel::High,
            reason: "The call chain resolves and all modeled guards pass.",
        };
    };
    Confidence {
        level: ConfidenceLevel::Conditional,
        reason,
    }
}

/// A single blocking diagnostic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    /// Stable identity for an async intervention and its terminal site.
    pub fingerprint: String,
    /// Stable identity shared by all paths to the same blocking site.
    pub terminal_fingerprint: String,
    /// Call made by async code.
    pub intervention_location: ReportLocation,
    /// Terminal blocking operation.
    pub terminal_location: ReportLocation,
    /// Execution context of the reported async path.
    pub context: ExecutionContext,
    /// Evidence supporting this static path. No runtime observation is implied.
    pub confidence: Confidence,
    /// Operation family of the terminal blocking call.
    pub category: crate::types::BlockingCategory,
    /// Whether the represented paths cross the same synchronous function.
    #[serde(skip)]
    pub shared_boundary: bool,
    /// Extra entry paths to this same primary and terminal site.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub additional_paths: Option<std::num::NonZeroUsize>,
    /// Stable Strato diagnostic code.
    pub code: ErrorCode,
    /// Diagnostic severity.
    pub severity: ReportSeverity,
    /// Human-readable diagnostic message.
    pub message: String,
    /// Primary intervention location.
    pub primary_location: ReportLocation,
    /// Additional deterministic context locations.
    pub related_locations: Vec<RelatedLocation>,
    /// Async-entry to blocking-root chain.
    pub chain: Vec<ReportChainLink>,
    /// Call expressions along the path, retained only for revision attribution.
    #[serde(skip)]
    pub call_sites: Vec<ReportLocation>,
    /// Remediation help text.
    pub help: String,
}

/// Stable diagnostic code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum ErrorCode {
    /// Direct blocking call in async function.
    #[serde(rename = "STRATO001")]
    Strato001,
    /// Transitive blocking call reachable from async context.
    #[serde(rename = "STRATO002")]
    Strato002,
    /// Blocking property access from async context.
    #[serde(rename = "STRATO003")]
    Strato003,
    /// Blocking dunder invocation from async context.
    #[serde(rename = "STRATO004")]
    Strato004,
}

/// JSON diagnostic severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ReportSeverity {
    /// Error severity.
    Error,
    /// Warning severity.
    Warning,
}

impl From<DiagnosticSeverity> for ReportSeverity {
    fn from(value: DiagnosticSeverity) -> Self {
        match value {
            DiagnosticSeverity::Error => Self::Error,
            DiagnosticSeverity::Warning => Self::Warning,
        }
    }
}

/// 1-indexed JSON source location.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct ReportLocation {
    /// Project-relative `/`-normalized file path.
    pub file: String,
    /// 1-indexed line.
    pub line: usize,
    /// 1-indexed character column.
    pub column: usize,
    /// Optional exclusive end line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_line: Option<usize>,
    /// Optional exclusive end column.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_column: Option<usize>,
}

/// Related diagnostic context.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct RelatedLocation {
    /// Project-relative `/`-normalized file path.
    pub file: String,
    /// 1-indexed line.
    pub line: usize,
    /// 1-indexed character column.
    pub column: usize,
    /// Context message.
    pub message: String,
}

/// One function entry in the diagnostic chain.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct ReportChainLink {
    /// Stable display name.
    pub function: String,
    /// Project-relative file, or null for external roots.
    pub file: Option<String>,
    /// Definition line, or null for external roots.
    pub line: Option<usize>,
    /// Whether this chain entry is async.
    pub is_async: bool,
    /// Whether this chain entry is first-party.
    pub is_first_party: bool,
}

/// Machine-readable classification for coverage policies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WarningKind {
    /// Invalid Python source.
    Syntax,
    /// Semantic adapter could not complete an analysis.
    Adapter,
    /// An import could not be resolved.
    Import,
    /// A local file or definition was skipped.
    Coverage,
    /// Non-fatal configuration mismatch.
    Configuration,
    /// Advisory only, independent of the analysis warning gate.
    LibraryOverride,
    /// Other recoverable warning.
    General,
}

/// A recoverable analysis warning.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct ReportWarning {
    /// Stable category, separate from the human message.
    pub kind: WarningKind,
    /// Human-readable warning message.
    pub message: String,
    /// Project-relative file path when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

/// Inputs required to build a deterministic report.
pub struct ReportInput<'a, S = String> {
    /// Project root used for relative output paths.
    pub project_root: &'a Utf8Path,
    /// Final call graph after propagation.
    pub graph: &'a CallGraph,
    /// SCC propagation facts.
    pub propagation: &'a PropagationResult,
    /// Syntax facts for first-party location ownership.
    pub syntax_by_path: &'a BTreeMap<Utf8PathBuf, FileSyntax>,
    /// Source text by path for byte-offset to 1-indexed coordinate conversion.
    pub source_text_by_path: &'a BTreeMap<Utf8PathBuf, S>,
    /// Effective blocking database for help text.
    pub blocking_database: &'a BlockingDatabase,
    /// Recoverable warnings collected by earlier phases.
    pub warnings: &'a [AnalysisWarning],
    /// Configured diagnostic severity.
    pub severity: DiagnosticSeverity,
}

// All source data is borrowed, regardless of the map's value type.
impl<S> Copy for ReportInput<'_, S> {}

impl<S> Clone for ReportInput<'_, S> {
    fn clone(&self) -> Self {
        *self
    }
}

/// Convert propagated blocking facts into deterministic output-facing diagnostics.
#[must_use]
pub fn build_report(input: ReportInput<'_>) -> Report {
    build_report_with_options(input, false, None, None, false, None)
}

fn first_sync(chain: &[ChainLink]) -> Option<&str> {
    chain
        .iter()
        .find(|link| !link.is_async)
        .map(|l| l.function_name.as_str())
}

/// Apply policy to individual interventions before grouping. Without a policy,
/// allocate full diagnostics only for the representatives of each group.
pub(crate) fn build_report_with_options(
    input: ReportInput<'_, impl AsRef<str>>,
    group: bool,
    selection: Option<&BTreeSet<String>>,
    mut filter: Option<&mut dyn FnMut(&Diagnostic) -> bool>,
    collect_calls: bool,
    mut individual_paths: Option<&mut Vec<Diagnostic>>,
) -> Report {
    if !input.propagation.has_entries() {
        return Report {
            version: REPORT_VERSION,
            diagnostics: Vec::new(),
            warnings: report_warnings(&input),
        };
    }
    let mut context = ReportContext::for_report(&input);
    context.collect_calls = collect_calls;
    let selected = context.selection(&input, selection);
    let mut diagnostics = Vec::new();
    let mut groups = BTreeMap::new();
    input
        .propagation
        .visit_reasons(input.graph, selected.as_deref(), |entry, reason| {
            if !group || filter.is_some() || individual_paths.is_some() {
                let Some(diagnostic) = diagnostic_for_reason(entry, reason, &input, &context)
                else {
                    return;
                };
                if filter.as_mut().is_some_and(|keep| !keep(&diagnostic)) {
                    return;
                }
                if !group {
                    diagnostics.push(diagnostic);
                    return;
                }
                // Capture only accepted paths. Grouping, policy counts and the
                // representative remain identical to an ordinary grouped report.
                if let Some(paths) = &mut individual_paths {
                    paths.push(diagnostic);
                }
            }
            let Some(chain) = async_first_party_chain(reason) else {
                return;
            };
            let code = classify_error_code(chain);
            let Some(primary) = select_primary_link(chain, code) else {
                return;
            };
            let site = |link: &ChainLink| {
                (
                    input.graph.node_id(&link.function_name),
                    link.call_site_location,
                )
            };
            let execution = context.execution.classify(chain);
            let key = (
                code,
                site(primary),
                chain.last().map(site),
                reason.root_cause,
                execution,
                confidence(chain, execution),
            );
            let (best, sample, count, shared) = groups
                .entry(key)
                .or_insert_with(|| (entry, reason.clone(), 0, true));
            *count += 1;
            *shared &= first_sync(chain) == first_sync(&sample.chain_links);
            // Tie-break in the same display order as expanded diagnostics.
            let node = |link: &ChainLink| {
                context.definitions.get(&link.function_name).map(|def| {
                    (
                        &def.display_name,
                        &def.location.file,
                        def.location.line,
                        def.is_async,
                    )
                })
            };
            if chain.len() < sample.chain_links.len()
                || (chain.len() == sample.chain_links.len()
                    && chain
                        .iter()
                        .map(node)
                        .cmp(sample.chain_links.iter().map(node))
                        .is_lt())
            {
                *best = entry;
                sample.clone_from(reason);
            }
        });
    for (entry, reason, count, shared) in groups.into_values() {
        if let Some(mut diagnostic) = diagnostic_for_reason(entry, &reason, &input, &context) {
            diagnostic.shared_boundary = shared;
            diagnostic.additional_paths = std::num::NonZeroUsize::new(count - 1);
            diagnostics.push(diagnostic);
        }
    }
    diagnostics.sort_by(compare_diagnostics);
    diagnostics.dedup();
    if let Some(paths) = individual_paths {
        paths.sort_by(compare_diagnostics);
        paths.dedup();
    }

    let warnings = report_warnings(&input);

    Report {
        version: REPORT_VERSION,
        diagnostics,
        warnings,
    }
}

pub(crate) fn report_warnings(input: &ReportInput<'_, impl AsRef<str>>) -> Vec<ReportWarning> {
    sorted_warnings(input.warnings, input.project_root)
}

pub(crate) fn sorted_warnings(items: &[AnalysisWarning], root: &Utf8Path) -> Vec<ReportWarning> {
    let mut warnings = items
        .iter()
        .map(|warning| report_warning(warning, root))
        .collect::<Vec<_>>();
    warnings.sort_by(compare_warnings);
    warnings.dedup();

    warnings
}

pub(crate) struct ReportContext {
    collect_calls: bool,
    execution: ContextIndex,
    occurrences: Vec<((SourceLocation, NodeId), usize)>,
    definitions: HashMap<String, DefinitionLocation>,
    dependencies: BTreeSet<String>,
    stub_origins: BTreeMap<String, ReportLocation>,
    line_starts: BTreeMap<Utf8PathBuf, Vec<usize>>,
}

impl ReportContext {
    pub(crate) fn definition(&self, key: &str) -> Option<(&str, &ReportLocation)> {
        self.definitions
            .get(key)
            .map(|definition| (definition.display_name.as_str(), &definition.location))
    }

    pub(crate) fn selection(
        &self,
        input: &ReportInput<'_, impl AsRef<str>>,
        selection: Option<&BTreeSet<String>>,
    ) -> Option<Vec<bool>> {
        selection.map(|files| {
            input
                .graph
                .nodes()
                .iter()
                .map(|node| {
                    self.definitions
                        .get(&node.identity)
                        .is_some_and(|d| files.contains(&d.location.file))
                        || self
                            .stub_origins
                            .get(&node.identity)
                            .is_some_and(|s| files.contains(&s.file))
                })
                .collect::<Vec<_>>()
        })
    }

    pub(crate) fn new(input: &ReportInput<'_, impl AsRef<str>>) -> Self {
        // Impact planning also needs nonblocking declarations, for example to
        // distinguish helpers with identical file and line selectors.
        Self::index(input, None)
    }

    fn for_report(input: &ReportInput<'_, impl AsRef<str>>) -> Self {
        let files = input.propagation.report_files(input.graph);
        Self::index(input, files.as_ref())
    }

    fn index(input: &ReportInput<'_, impl AsRef<str>>, files: Option<&ReportFiles<'_>>) -> Self {
        let include = |path: &Utf8Path| files.is_none_or(|paths| paths.contains_key(path));
        let sources = input
            .syntax_by_path
            .iter()
            .filter(|(path, _)| include(path));
        let count = files.map_or_else(
            || {
                sources
                    .clone()
                    .map(|(_, syntax)| syntax.functions.len())
                    .sum()
            },
            |paths| paths.values().map(BTreeSet::len).sum(),
        );
        let mut definitions = HashMap::with_capacity(count);
        let line_starts = input
            .source_text_by_path
            .iter()
            .filter(|(path, _)| include(path))
            .map(|(path, source)| {
                let starts = std::iter::once(0)
                    .chain(
                        source
                            .as_ref()
                            .match_indices('\n')
                            .map(|(offset, _)| offset + 1),
                    )
                    .collect();
                (path.clone(), starts)
            })
            .collect::<BTreeMap<_, Vec<usize>>>();
        for (path, syntax) in sources.clone() {
            if syntax.kind == FileKind::Stub {
                continue;
            }
            let module = display_module(path, input.project_root);
            let relative = relative_path(path, input.project_root);
            let Some(source) = input.source_text_by_path.get(path) else {
                continue;
            };
            let starts = &line_starts[path];
            let names = files.and_then(|paths| {
                let offsets = paths.get(path.as_path())?;
                relevant_names(syntax, &module, offsets)
            });
            for function in &syntax.functions {
                let display_name =
                    first_party_display_name(&module, &function.qualified_name, function.is_async);
                if names
                    .as_ref()
                    .is_some_and(|names| !names.contains(lexical_name(&display_name).as_ref()))
                {
                    continue;
                }
                if let Some(location) =
                    indexed_location(&relative, function.location, source.as_ref(), starts)
                {
                    let identity = crate::types::definition_key(path, function);
                    let definition = DefinitionLocation {
                        path: path.clone(),
                        display_name,
                        location,
                        is_async: function.is_async,
                    };
                    definitions.insert(identity, definition);
                }
            }
        }
        let mut stub_origins = BTreeMap::new();
        for (name, path, site) in input.graph.stub_origins() {
            if let Some(location) = location_for(
                path,
                site,
                input.project_root,
                input.source_text_by_path,
                &line_starts,
            ) {
                stub_origins.insert(name.to_owned(), location);
            }
        }
        let occurrences = site_occurrences(input, &definitions);
        Self {
            collect_calls: false,
            execution: ContextIndex::new(input.project_root, sources),
            occurrences,
            dependencies: input
                .graph
                .dependencies
                .iter()
                .map(|id| input.graph.nodes()[id.0].identity.clone())
                .collect(),
            definitions,
            stub_origins,
            line_starts,
        }
    }
}

/// Number only identical expressions within a qualified name, in source order.
/// This distinguishes repeated calls while surviving shifted line numbers,
/// unrelated edits, and relocation of the checkout. Use the lexical name so
/// repeated definitions or anonymous functions cannot mask each other.
fn site_occurrences(
    input: &ReportInput<'_, impl AsRef<str>>,
    definitions: &HashMap<String, DefinitionLocation>,
) -> Vec<((SourceLocation, NodeId), usize)> {
    let mut by_id = vec![None; input.graph.nodes().len()];
    for (name, definition) in definitions {
        if let Some(id) = input.graph.node_id(name) {
            by_id[id.0] = Some(definition);
        }
    }
    let mut sites = Vec::new();
    for edge in input.graph.edges() {
        if by_id[edge.from.0].is_some() {
            sites.push(((edge.location, edge.from), 0));
        }
        if let Some(site) = edge.via_location.zip(edge.via)
            && by_id[site.1.0].is_some()
        {
            sites.push((site, 0));
        }
    }
    sites.sort_unstable_by_key(|&(key, _)| key);
    sites.dedup_by_key(|(key, _)| *key);
    let mut counts = HashMap::with_capacity(sites.len());
    for (key, occurrence) in &mut sites {
        let (location, id) = *key;
        let Some(definition) = by_id[id.0] else {
            continue;
        };
        let Some(expr) = expression(input, definition, location) else {
            continue;
        };
        let next = counts
            .entry((
                definition.path.as_str(),
                lexical_name(&definition.display_name),
                expr,
            ))
            .or_insert(0);
        *occurrence = *next;
        *next += 1;
    }
    sites
}

fn expression<'a>(
    input: &ReportInput<'a, impl AsRef<str>>,
    definition: &DefinitionLocation,
    site: SourceLocation,
) -> Option<&'a str> {
    input
        .source_text_by_path
        .get(&definition.path)?
        .as_ref()
        .get(site.start as usize..site.end as usize)
}

fn site_fingerprint(
    link: &ChainLink,
    target: &str,
    input: &ReportInput<'_, impl AsRef<str>>,
    context: &ReportContext,
) -> Option<String> {
    let site = link.call_site_location?;
    let id = input.graph.node_id(&link.function_name)?;
    let definition = context.definitions.get(&link.function_name)?;
    let expr = expression(input, definition, site)?;
    let index = context
        .occurrences
        .binary_search_by_key(&(site, id), |&(key, _)| key)
        .ok()?;
    let ordinal = context.occurrences[index].1;
    let identity = (
        "strato.site.v1",
        &definition.location.file,
        lexical_name(&definition.display_name),
        expr,
        ordinal,
        target,
    );
    Some(strato_cache::sha256_hex(
        &serde_json::to_vec(&identity).ok()?,
    ))
}

#[derive(Clone)]
struct DefinitionLocation {
    path: Utf8PathBuf,
    display_name: String,
    location: ReportLocation,
    is_async: bool,
}

// Include all definitions sharing the same displayed lexical name. An
// unreachable sibling can still precede a reported expression in source
// order and contribute to its fingerprint ordinal.
fn relevant_names(
    syntax: &FileSyntax,
    module: &str,
    offsets: &BTreeSet<u32>,
) -> Option<HashSet<String>> {
    if offsets.len() >= syntax.functions.len() {
        return None;
    }
    Some(
        syntax
            .functions
            .iter()
            .filter(|function| offsets.contains(&function.location.start))
            .map(|function| {
                let name =
                    first_party_display_name(module, &function.qualified_name, function.is_async);
                if name.contains('@') {
                    lexical_name(&name).into_owned()
                } else {
                    name
                }
            })
            .collect(),
    )
}

// Lambda identities and some nested names contain source byte offsets.
// Keep them in the rendered chain, but never hash the offsets.
fn lexical_name(name: &str) -> std::borrow::Cow<'_, str> {
    if !name.contains('@') {
        return name.into();
    }
    name.split('.')
        .map(|part| part.split_once('@').map_or(part, |(name, _)| name))
        .collect::<Vec<_>>()
        .join(".")
        .into()
}

pub(crate) fn diagnostic_for_reason(
    node_id: NodeId,
    reason: &BlockingReason,
    input: &ReportInput<'_, impl AsRef<str>>,
    context: &ReportContext,
) -> Option<Diagnostic> {
    let chain = async_first_party_chain(reason)?;
    if input.graph.nodes().get(node_id.0)?.identity != chain[0].function_name {
        return None;
    }

    let code = classify_error_code(chain);
    let primary_link = select_primary_link(chain, code)?;
    let mut primary_location = location_for_link(
        primary_link,
        input.project_root,
        input.source_text_by_path,
        context,
    )?;
    if code == ErrorCode::Strato003 {
        adjust_bare_property_location(&mut primary_location, primary_link, input, context);
    }
    let root = input.graph.nodes().get(reason.root_cause.0)?;
    let root_name = root.identity.as_str();
    let message_subject = special_subject(chain, code).unwrap_or(root_name);
    let diagnostic_chain = report_chain(chain, root_name, context);
    let related_locations = related_locations(chain, code, root_name, context, input);
    let database_name = input.graph.database_name(reason.root_cause);
    let mut help = help_text(code, database_name, input.blocking_database);

    if let Some(note) = &reason.uncertainty {
        help = format!("{note}. {help}");
    }
    if let Some(note) = input.graph.reasons.get(&reason.root_cause) {
        help = format!("{note}. {help}");
    }
    let terminal = chain.last()?;
    let intervention = select_async_boundary(chain)?;
    let sink = input
        .blocking_database
        .canonical_name(&root.qualified_name)
        .unwrap_or(&root.qualified_name);
    let terminal_fingerprint = site_fingerprint(terminal, sink, input, context)?;
    let fingerprint = site_fingerprint(intervention, &terminal_fingerprint, input, context)?;
    let location =
        |link| location_for_link(link, input.project_root, input.source_text_by_path, context);
    let execution = context.execution.classify(chain);
    Some(Diagnostic {
        fingerprint,
        terminal_fingerprint,
        intervention_location: location(intervention)?,
        terminal_location: location(terminal)?,
        context: execution,
        confidence: confidence(chain, execution),
        category: input
            .blocking_database
            .entries
            .get(database_name)
            .or_else(|| input.blocking_database.entries.get(sink))
            .map_or(crate::types::BlockingCategory::Other, |entry| {
                entry.category
            }),
        shared_boundary: true,
        additional_paths: None,
        code,
        severity: input.severity.into(),
        message: message_text(code, &intervention.function_name, message_subject),
        primary_location,
        related_locations,
        chain: diagnostic_chain,
        call_sites: if context.collect_calls {
            chain
                .iter()
                .filter(|link| link.is_first_party)
                .filter_map(location)
                .collect()
        } else {
            Vec::new()
        },
        help,
    })
}

fn adjust_bare_property_location(
    location: &mut ReportLocation,
    link: &ChainLink,
    input: &ReportInput<'_, impl AsRef<str>>,
    context: &ReportContext,
) {
    let Some(definition) = context.definitions.get(&link.function_name) else {
        return;
    };
    let path = &definition.path;
    let Some(source) = input.source_text_by_path.get(path) else {
        return;
    };
    let Some(&start) = context
        .line_starts
        .get(path)
        .and_then(|starts| starts.get(location.line.saturating_sub(1)))
    else {
        return;
    };
    let Some(source_line) = source.as_ref()[start..].lines().next() else {
        return;
    };
    let Some((before, after)) = link.call_site_location.and_then(|site| {
        let index = usize::try_from(site.start).ok()?.checked_sub(start)?;
        source_line.split_at_checked(index)
    }) else {
        return;
    };
    let leading = before.len() - before.trim_start().len();
    let expression_prefix = before[leading..].trim_end();
    if !expression_prefix.is_empty()
        && expression_prefix
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '.')
        && after
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch.is_ascii_whitespace())
    {
        location.column = before[..leading].chars().count() + 1;
    }
}

fn special_subject(chain: &[ChainLink], code: ErrorCode) -> Option<&str> {
    let edge_kind = match code {
        ErrorCode::Strato003 => EdgeKind::PropertyAccess,
        ErrorCode::Strato004 => EdgeKind::ImplicitDunder,
        ErrorCode::Strato001 | ErrorCode::Strato002 => return None,
    };
    chain
        .iter()
        .find(|link| link.edge_kind == edge_kind)
        .map(|link| link.callee_name.as_str())
}

fn async_first_party_chain(reason: &BlockingReason) -> Option<&[ChainLink]> {
    let chain = reason.chain_links.as_slice();
    let first = chain.first()?;
    (first.is_async && first.is_first_party).then_some(chain)
}

fn classify_error_code(chain: &[ChainLink]) -> ErrorCode {
    for link in chain {
        match link.edge_kind {
            EdgeKind::PropertyAccess => return ErrorCode::Strato003,
            EdgeKind::ImplicitDunder => return ErrorCode::Strato004,
            _ => {}
        }
    }
    if chain.last().is_some_and(|terminal| terminal.is_async) {
        ErrorCode::Strato001
    } else {
        ErrorCode::Strato002
    }
}

fn select_primary_link(chain: &[ChainLink], code: ErrorCode) -> Option<&ChainLink> {
    match code {
        ErrorCode::Strato003 => chain
            .iter()
            .find(|link| link.edge_kind == EdgeKind::PropertyAccess),
        ErrorCode::Strato004 => chain
            .iter()
            .find(|link| link.edge_kind == EdgeKind::ImplicitDunder),
        ErrorCode::Strato001 | ErrorCode::Strato002 => chain
            .iter()
            .rev()
            .find(|link| link.is_first_party && link.call_site_location.is_some())
            .or_else(|| chain.first()),
    }
}

fn select_async_boundary(chain: &[ChainLink]) -> Option<&ChainLink> {
    chain
        .windows(2)
        .find_map(|window| {
            (window[0].is_first_party
                && (!window[1].is_first_party || (window[0].is_async && !window[1].is_async)))
                .then_some(&window[0])
        })
        .or_else(|| chain.last())
}

fn location_for_link(
    link: &ChainLink,
    project_root: &Utf8Path,
    source_text_by_path: &BTreeMap<Utf8PathBuf, impl AsRef<str>>,
    context: &ReportContext,
) -> Option<ReportLocation> {
    let definition = context.definitions.get(&link.function_name)?;
    let path = &definition.path;
    location_for(
        path,
        link.call_site_location?,
        project_root,
        source_text_by_path,
        &context.line_starts,
    )
}

fn report_chain(
    chain: &[ChainLink],
    root_name: &str,
    context: &ReportContext,
) -> Vec<ReportChainLink> {
    let mut entries = Vec::with_capacity(chain.len() + 1);
    for link in chain {
        entries.push(chain_entry(
            &link.function_name,
            link.is_async,
            link.is_first_party,
            context,
        ));
    }
    entries.push(chain_entry(root_name, false, false, context));
    entries
}

pub(crate) fn chain_entry(
    function_name: &str,
    fallback_async: bool,
    fallback_first_party: bool,
    context: &ReportContext,
) -> ReportChainLink {
    if let Some(definition) = context.definitions.get(function_name) {
        return ReportChainLink {
            function: definition.display_name.clone(),
            file: Some(definition.location.file.clone()),
            line: Some(definition.location.line),
            is_async: definition.is_async,
            is_first_party: !context.dependencies.contains(function_name),
        };
    }
    ReportChainLink {
        function: display_name(function_name),
        file: None,
        line: None,
        is_async: fallback_async,
        is_first_party: fallback_first_party,
    }
}

fn related_locations(
    chain: &[ChainLink],
    code: ErrorCode,
    root_name: &str,
    context: &ReportContext,
    input: &ReportInput<'_, impl AsRef<str>>,
) -> Vec<RelatedLocation> {
    let mut locations = Vec::new();
    if let Some(async_definition) = context.definitions.get(&chain[0].function_name) {
        locations.push(related(
            &async_definition.location,
            format!(
                "async function {} defined here",
                async_definition.display_name
            ),
        ));
    }

    match code {
        ErrorCode::Strato001 => {}
        ErrorCode::Strato002 => {
            for link in chain.iter().skip(1).filter(|link| link.is_first_party) {
                if let Some(definition) = context.definitions.get(&link.function_name) {
                    let mut site = related(
                        &definition.location,
                        format!("{} defined here", definition.display_name),
                    );
                    site.column = 1;
                    locations.push(site);
                }
            }
            if let Some(boundary) = select_async_boundary(chain)
                && let Some(location) = location_for_link(
                    boundary,
                    input.project_root,
                    input.source_text_by_path,
                    context,
                )
                && Some(boundary) != chain.last()
            {
                locations.push(related(
                    &location,
                    format!("async boundary: {}", display_name(&boundary.callee_name)),
                ));
            }
        }
        ErrorCode::Strato003 => add_special_related(
            &mut locations,
            chain,
            EdgeKind::PropertyAccess,
            "property accessor defined here",
            context,
        ),
        ErrorCode::Strato004 => add_special_related(
            &mut locations,
            chain,
            EdgeKind::ImplicitDunder,
            "dunder method defined here",
            context,
        ),
    }

    if code != ErrorCode::Strato001
        && let Some(terminal) = chain.last()
        && let Some(location) = location_for_link(
            terminal,
            input.project_root,
            input.source_text_by_path,
            context,
        )
    {
        locations.push(related(
            &location,
            format!("blocking call: {}", display_name(root_name)),
        ));
    }
    let definition = context.definitions.get(root_name);
    if let Some(root) = definition {
        locations.push(related(
            &root.location,
            format!("blocking function {} defined here", root.display_name),
        ));
    }
    if let Some(origin) = context.stub_origins.get(root_name) {
        let name = definition.map_or(root_name, |root| root.display_name.as_str());
        locations.push(related(
            origin,
            format!("{name} marked blocking with @blocking in stub"),
        ));
    }

    dedupe_related(locations)
}

fn add_special_related(
    locations: &mut Vec<RelatedLocation>,
    chain: &[ChainLink],
    edge_kind: EdgeKind,
    message: &str,
    context: &ReportContext,
) {
    if let Some(link) = chain.iter().find(|link| link.edge_kind == edge_kind)
        && let Some(definition) = context.definitions.get(&link.callee_name)
    {
        locations.push(related(&definition.location, message.to_string()));
    }
}

fn related(location: &ReportLocation, message: String) -> RelatedLocation {
    RelatedLocation {
        file: location.file.clone(),
        line: location.line,
        column: location.column,
        message,
    }
}

fn dedupe_related(locations: Vec<RelatedLocation>) -> Vec<RelatedLocation> {
    let mut seen = std::collections::BTreeSet::new();
    locations
        .into_iter()
        .filter(|item| seen.insert(item.clone()))
        .collect()
}

fn message_text(code: ErrorCode, async_name: &str, root_name: &str) -> String {
    match code {
        ErrorCode::Strato001 => format!(
            "Direct blocking call to '{}' in async function '{}'",
            display_name(root_name),
            display_name(async_name)
        ),
        ErrorCode::Strato002 => "Transitive blocking call reachable from async context".to_string(),
        ErrorCode::Strato003 => format!(
            "Async function '{}' accesses blocking property '{}'",
            display_name(async_name),
            display_name(root_name)
        ),
        ErrorCode::Strato004 => format!(
            "Async function '{}' calls blocking dunder method '{}'",
            display_name(async_name),
            display_name(root_name)
        ),
    }
}

fn help_text(code: ErrorCode, root_name: &str, database: &BlockingDatabase) -> String {
    let recommendation = database
        .canonical_name(root_name)
        .and_then(|name| database.entries.get(name))
        .map_or("Use an async alternative", |entry| entry.help.as_str());
    match code {
        ErrorCode::Strato003 => {
            format!(
                "Avoid blocking I/O in property accessors used from async code. {recommendation}"
            )
        }
        ErrorCode::Strato004 => format!(
            "Avoid blocking I/O in dunder methods invoked from async code. {recommendation}"
        ),
        ErrorCode::Strato001 => {
            format!("{recommendation} or offload the call from the async function")
        }
        ErrorCode::Strato002 => format!(
            "Offload the synchronous call at the async boundary or convert the chain to async. {recommendation}"
        ),
    }
}

fn report_warning(warning: &AnalysisWarning, project_root: &Utf8Path) -> ReportWarning {
    match warning {
        AnalysisWarning::LibraryOverride { message } => ReportWarning {
            kind: WarningKind::LibraryOverride,
            file: None,
            message: message.clone(),
        },
        AnalysisWarning::SkippedInput { path, reason } => ReportWarning {
            kind: WarningKind::Coverage,
            message: format!("Skipped input: {reason}"),
            file: Some(relative_path(path, project_root)),
        },
        AnalysisWarning::SyntaxError { path, error } => {
            let file = relative_path(path, project_root);
            ReportWarning {
                kind: WarningKind::Syntax,
                message: format!("Syntax error: {error}"),
                file: Some(file),
            }
        }
        AnalysisWarning::Adapter { path, error } => ReportWarning {
            kind: WarningKind::Adapter,
            message: format!("adapter warning: {error}"),
            file: path.as_ref().map(|path| relative_path(path, project_root)),
        },
        AnalysisWarning::Import { path, message }
        | AnalysisWarning::Coverage { path, message }
        | AnalysisWarning::Configuration { path, message }
        | AnalysisWarning::General { path, message } => ReportWarning {
            kind: match warning {
                AnalysisWarning::Import { .. } => WarningKind::Import,
                AnalysisWarning::Coverage { .. } => WarningKind::Coverage,
                AnalysisWarning::Configuration { .. } => WarningKind::Configuration,
                _ => WarningKind::General,
            },
            message: message.clone(),
            file: path.as_ref().map(|path| relative_path(path, project_root)),
        },
    }
}

fn location_for(
    path: &Utf8Path,
    source_location: SourceLocation,
    project_root: &Utf8Path,
    source_text_by_path: &BTreeMap<Utf8PathBuf, impl AsRef<str>>,
    line_starts: &BTreeMap<Utf8PathBuf, Vec<usize>>,
) -> Option<ReportLocation> {
    let source = source_text_by_path.get(path)?.as_ref();
    let starts = line_starts.get(path)?;
    indexed_location(
        &relative_path(path, project_root),
        source_location,
        source,
        starts,
    )
}

fn indexed_location(
    file: &str,
    source_location: SourceLocation,
    source: &str,
    starts: &[usize],
) -> Option<ReportLocation> {
    let offset = usize::try_from(source_location.start).ok()?;
    let line = starts.partition_point(|start| *start <= offset);
    let column = source.get(starts[line - 1]..offset)?.chars().count() + 1;
    let end = usize::try_from(source_location.end).ok()?;
    let end_line = starts.partition_point(|start| *start <= end);
    let end_column = source.get(starts[end_line - 1]..end)?.chars().count() + 1;
    Some(ReportLocation {
        file: file.to_owned(),
        line,
        column,
        end_line: Some(end_line),
        end_column: Some(end_column),
    })
}

pub(crate) fn relative_path(path: &Utf8Path, project_root: &Utf8Path) -> String {
    // Keep sibling stub/source directories project-relative as well. Only
    // distinct filesystem roots (e.g. Windows drive letters) need full paths.
    for (levels, ancestor) in project_root.ancestors().enumerate() {
        if let Ok(suffix) = path.strip_prefix(ancestor) {
            let relative = suffix.as_str().replace('\\', "/");
            if levels == 0 {
                return relative;
            }
            return format!("{}{relative}", "../".repeat(levels));
        }
    }
    path.as_str().replace('\\', "/")
}

fn display_module(path: &Utf8Path, project_root: &Utf8Path) -> String {
    let relative = path.strip_prefix(project_root).unwrap_or(path);
    let relative = relative
        .iter()
        .enumerate()
        .find(|(_, v)| matches!(*v, "site-packages" | "dist-packages"))
        .map_or_else(
            || relative.to_owned(),
            |(i, _)| relative.iter().skip(i + 1).collect::<Utf8PathBuf>(),
        );
    let stem_path = relative.with_extension("");
    let mut module = stem_path.as_str().replace('\\', "/").replace('/', ".");
    if let Some(prefix) = module.strip_suffix(".__init__") {
        module.truncate(prefix.len());
    }
    module
}

fn first_party_display_name(module: &str, qualified_name: &str, is_async: bool) -> String {
    if is_async {
        return display_name(qualified_name);
    }
    if module == "main"
        || module.rsplit('.').next() == Some("main")
        || qualified_name
            .strip_prefix(module)
            .is_some_and(|suffix| suffix.starts_with('.'))
    {
        display_name(qualified_name)
    } else {
        format!("{module}.{}", display_name(qualified_name))
    }
}

fn display_name(name: &str) -> String {
    let name = name.rsplit_once(':').map_or(name, |(_, name)| name);
    crate::types::display_qualified_name(name.strip_prefix("main.").unwrap_or(name))
}

fn compare_diagnostics(left: &Diagnostic, right: &Diagnostic) -> Ordering {
    left.primary_location
        .file
        .cmp(&right.primary_location.file)
        .then_with(|| left.primary_location.line.cmp(&right.primary_location.line))
        .then_with(|| {
            left.primary_location
                .column
                .cmp(&right.primary_location.column)
        })
        .then_with(|| left.code.cmp(&right.code))
        .then_with(|| left.chain.cmp(&right.chain))
        .then_with(|| left.message.cmp(&right.message))
        .then_with(|| left.related_locations.cmp(&right.related_locations))
}

fn compare_warnings(left: &ReportWarning, right: &ReportWarning) -> Ordering {
    left.file
        .cmp(&right.file)
        .then_with(|| left.message.cmp(&right.message))
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use camino::Utf8PathBuf;
    use serde_json::json;

    use crate::{
        graph::{BlockingStatus, CallEdge, CallGraph, CallableKind, EdgeKind, NodeId},
        propagator::propagate_blocking,
        reporter::{ReportInput, build_report},
        types::{
            AnalysisWarning, BlockingCategory, BlockingDatabase, BlockingEntry, DiagnosticSeverity,
            FileKind, FileSyntax, FunctionSyntax, SourceLocation,
        },
    };

    fn loc(source: &str, needle: &str) -> SourceLocation {
        let start = source.find(needle).expect("needle in source");
        SourceLocation {
            start: start.try_into().expect("test offset fits u32"),
            end: (start + needle.len())
                .try_into()
                .expect("test offset fits u32"),
        }
    }

    fn loc_last(source: &str, needle: &str) -> SourceLocation {
        let start = source.rfind(needle).expect("needle in source");
        SourceLocation {
            start: start.try_into().expect("test offset fits u32"),
            end: (start + needle.len())
                .try_into()
                .expect("test offset fits u32"),
        }
    }

    fn function(
        graph: &mut CallGraph,
        name: &str,
        is_async: bool,
        status: BlockingStatus,
        location: SourceLocation,
    ) -> NodeId {
        graph.add_node_with_identity(
            format!("/workspace/main.py:{name}@{}", location.start),
            name.to_string(),
            if is_async {
                CallableKind::AsyncFunction
            } else {
                CallableKind::Function
            },
            is_async,
            Some(location),
            status,
        )
    }

    fn external(graph: &mut CallGraph, name: &str) -> NodeId {
        graph.add_node(
            name.to_string(),
            CallableKind::Function,
            false,
            None,
            BlockingStatus::KnownBlocking,
        )
    }

    fn call(
        graph: &mut CallGraph,
        from: NodeId,
        to: NodeId,
        kind: EdgeKind,
        location: SourceLocation,
    ) {
        graph.add_edge(CallEdge {
            conditions: Vec::new(),
            bindings: Vec::new(),
            forwarded: Vec::new(),
            from,
            to,
            kind,
            location,
            in_executor: false,
            via: None,
            via_location: None,
            protected: false,
        });
    }

    fn syntax(
        path: &Utf8PathBuf,
        functions: Vec<(&str, bool, SourceLocation)>,
    ) -> BTreeMap<Utf8PathBuf, FileSyntax> {
        BTreeMap::from([(
            path.clone(),
            FileSyntax {
                context: Box::default(),
                path: path.clone(),
                kind: FileKind::Source,
                functions: functions
                    .into_iter()
                    .map(|(name, is_async, location)| FunctionSyntax {
                        name: name.rsplit('.').next().unwrap_or(name).to_string(),
                        qualified_name: name.to_string(),
                        is_async,
                        decorators: Vec::new(),
                        location,
                    })
                    .collect(),
                classes: Vec::new(),
                imports: Vec::new(),
                call_sites: Vec::new(),
            },
        )])
    }

    fn database() -> BlockingDatabase {
        BlockingDatabase {
            aliases: BTreeMap::new(),
            rules: BTreeMap::new(),
            entries: BTreeMap::from([(
                "time.sleep".to_string(),
                BlockingEntry {
                    name: "time.sleep".to_string(),
                    help: "Use asyncio.sleep()".to_string(),
                    category: BlockingCategory::Sleep,
                },
            )]),
            blocking_modules: BTreeSet::new(),
            configured_entries: BTreeSet::new(),
        }
    }

    fn report_json(
        graph: &CallGraph,
        propagation: &crate::propagator::PropagationResult,
        path: &Utf8PathBuf,
        source: &str,
        warnings: &[AnalysisWarning],
    ) -> serde_json::Value {
        let root = Utf8PathBuf::from("/workspace");
        let source_text = BTreeMap::from([(path.clone(), source.to_string())]);
        let syntax_by_path = syntax(
            path,
            graph
                .nodes()
                .iter()
                .filter_map(|node| {
                    node.location
                        .map(|location| (node.qualified_name.as_str(), node.is_async, location))
                })
                .collect(),
        );
        build_report(ReportInput {
            project_root: &root,
            graph,
            propagation,
            syntax_by_path: &syntax_by_path,
            source_text_by_path: &source_text,
            blocking_database: &database(),
            warnings,
            severity: DiagnosticSeverity::Error,
        })
        .to_json_value()
    }

    #[test]
    fn occurrence_filter_keeps_anonymous_siblings_with_distinct_offsets() {
        let path = Utf8PathBuf::from("/workspace/main.py");
        let source = "one = lambda: invoke()\ntwo = lambda: invoke()\ndef other(): pass\n";
        let first = loc(source, "lambda");
        let second = loc_last(source, "lambda");
        let sources = syntax(
            &path,
            vec![
                ("<lambda>@6", false, first),
                ("<lambda>@29", false, second),
                ("other", false, loc(source, "other")),
            ],
        );
        let names = super::relevant_names(&sources[&path], "main", &BTreeSet::from([second.start]))
            .unwrap();
        assert!(names.contains("<lambda>"));
        assert_eq!(names.len(), 1);
    }

    #[test]
    fn streamed_report_matches_full_index_for_callbacks_stubs_and_redefinitions() {
        let root = Utf8PathBuf::from("/workspace");
        let main = root.join("main.py");
        let wrapper = root.join("path:with:colons/forward.py");
        let stub = root.join("time.pyi");
        let unused = root.join("unused.py");
        let code = "async def run(): invoke()\nasync def run(): invoke()\ndef ignored(): pass\n";
        let forward = "def invoke(fn): fn()\n";
        let other = "def unused(): time.sleep()\n";
        let declaration = "def sleep(): ...\n";
        let source = BTreeMap::from([
            (main.clone(), code.to_owned()),
            (wrapper.clone(), forward.to_owned()),
            (stub.clone(), declaration.to_owned()),
            (unused.clone(), other.to_owned()),
        ]);
        let first = loc(code, "run");
        let second = loc_last(code, "run");
        let mut sources = syntax(
            &main,
            vec![
                ("run", true, first),
                ("run", true, second),
                ("ignored", false, loc(code, "ignored")),
            ],
        );
        let mut graph = CallGraph::default();
        let mut helper = |path: &Utf8PathBuf, name: &str, site: SourceLocation| {
            sources.extend(syntax(path, vec![(name, false, site)]));
            graph.add_node_with_identity(
                format!("{path}:{name}@{}", site.start),
                name.to_owned(),
                CallableKind::Function,
                false,
                Some(site),
                BlockingStatus::Unknown,
            )
        };
        let via = helper(&wrapper, "invoke", loc(forward, "invoke"));
        let detached = helper(&unused, "unused", loc(other, "unused"));
        let previous = function(&mut graph, "run", true, BlockingStatus::Unknown, first);
        let entry = function(&mut graph, "run", true, BlockingStatus::Unknown, second);
        let sink = external(&mut graph, "time.sleep");
        graph.record_stub_origin(sink, (stub.clone(), loc(declaration, "sleep")));
        let direct = EdgeKind::DirectCall;
        call(&mut graph, previous, via, direct, loc(code, "invoke()"));
        call(
            &mut graph,
            detached,
            sink,
            direct,
            loc(other, "time.sleep()"),
        );
        graph.add_edge(CallEdge {
            from: entry,
            to: sink,
            kind: direct,
            location: loc_last(code, "invoke()"),
            via: Some(via),
            via_location: Some(loc(forward, "fn()")),
            in_executor: false,
            protected: false,
            conditions: vec![],
            bindings: vec![],
            forwarded: vec![],
        });
        graph.finish_edges();
        let mut full = graph.clone();
        let materialized = propagate_blocking(&mut full);
        let streamed = crate::propagator::propagate_for_project(&mut graph, &sources, &root, false);
        assert_eq!(full, graph);
        let files = streamed.report_files(&graph).unwrap();
        assert_eq!(files.len(), 3);
        for path in [&main, &wrapper, &stub] {
            assert!(files.contains_key(path.as_path()));
        }
        let names = super::relevant_names(&sources[&main], "main", &files[main.as_path()]).unwrap();
        assert!(names.contains("run"));
        assert!(!names.contains("ignored"));
        let report = |graph, propagation| {
            build_report(ReportInput {
                project_root: &root,
                graph,
                propagation,
                syntax_by_path: &sources,
                source_text_by_path: &source,
                blocking_database: &database(),
                warnings: &[],
                severity: DiagnosticSeverity::Error,
            })
        };
        let expected = report(&full, &materialized);
        assert_eq!(expected.diagnostics.len(), 1);
        assert_eq!(expected.diagnostics[0].intervention_location.line, 2);
        assert_eq!(report(&graph, &streamed), expected);
    }

    #[test]
    fn reporter_diagnostics_json_shape_and_one_indexed_coordinates_are_deterministic() {
        let source = "async def handler():\n    helper()\n\ndef helper():\n    time.sleep(1)\n";
        let path = Utf8PathBuf::from("/workspace/main.py");
        let mut graph = CallGraph::default();
        let handler = function(
            &mut graph,
            "handler",
            true,
            BlockingStatus::Unknown,
            loc(source, "handler"),
        );
        let helper = function(
            &mut graph,
            "helper",
            false,
            BlockingStatus::Unknown,
            loc_last(source, "helper"),
        );
        let sleep = external(&mut graph, "time.sleep");
        call(
            &mut graph,
            handler,
            helper,
            EdgeKind::DirectCall,
            loc(source, "helper()"),
        );
        call(
            &mut graph,
            helper,
            sleep,
            EdgeKind::DirectCall,
            loc(source, "time.sleep(1)"),
        );
        let propagation = propagate_blocking(&mut graph);

        let first = report_json(&graph, &propagation, &path, source, &[]);
        let second = report_json(&graph, &propagation, &path, source, &[]);

        assert_eq!(first, second);
        assert_eq!(
            serde_json::to_string(&first).unwrap(),
            serde_json::to_string(&second).unwrap()
        );
        assert_eq!(
            first,
            json!({
                "version": "2.0",
                "diagnostics": [{
                    "confidence": {"level":"high","reason":"The call chain resolves and all modeled guards pass."},
                    "category": "sleep",
                    "context": {"source": "application", "entry": "unknown", "repeated": false},
                    "fingerprint": first["diagnostics"][0]["fingerprint"],
                    "terminal_fingerprint": first["diagnostics"][0]["terminal_fingerprint"],
                    "intervention_location": {"file": "main.py", "line": 2, "column": 5, "end_line": 2, "end_column": 13},
                    "terminal_location": {"file": "main.py", "line": 5, "column": 5, "end_line": 5, "end_column": 18},
                    "code": "STRATO002",
                    "severity": "error",
                    "message": "Transitive blocking call reachable from async context",
                    "primary_location": {"file": "main.py", "line": 5, "column": 5, "end_line": 5, "end_column": 18},
                    "related_locations": [
                        {"file": "main.py", "line": 1, "column": 11, "message": "async function handler defined here"},
                        {"file": "main.py", "line": 4, "column": 1, "message": "helper defined here"},
                        {"file": "main.py", "line": 2, "column": 5, "message": "async boundary: helper"},
                        {"file": "main.py", "line": 5, "column": 5, "message": "blocking call: time.sleep"}
                    ],
                    "chain": [
                        {"function": "handler", "file": "main.py", "line": 1, "is_async": true, "is_first_party": true},
                        {"function": "helper", "file": "main.py", "line": 4, "is_async": false, "is_first_party": true},
                        {"function": "time.sleep", "file": null, "line": null, "is_async": false, "is_first_party": false}
                    ],
                    "help": "Offload the synchronous call at the async boundary or convert the chain to async. Use asyncio.sleep()"
                }],
                "warnings": []
            })
        );
    }

    #[test]
    fn reporter_diagnostics_sort_by_location_code_chain_and_warn_deterministically() {
        let source = "async def zed():\n    time.sleep(1)\nasync def alpha():\n    time.sleep(1)\n";
        let path = Utf8PathBuf::from("/workspace/main.py");
        let mut graph = CallGraph::default();
        let zed = function(
            &mut graph,
            "zed",
            true,
            BlockingStatus::Unknown,
            loc(source, "zed"),
        );
        let alpha = function(
            &mut graph,
            "alpha",
            true,
            BlockingStatus::Unknown,
            loc(source, "alpha"),
        );
        let sleep = external(&mut graph, "time.sleep");
        call(
            &mut graph,
            zed,
            sleep,
            EdgeKind::DirectCall,
            loc(source, "time.sleep(1)"),
        );
        let second_sleep_offset = source.rfind("time.sleep(1)").expect("second sleep");
        call(
            &mut graph,
            alpha,
            sleep,
            EdgeKind::DirectCall,
            SourceLocation {
                start: second_sleep_offset.try_into().unwrap(),
                end: (second_sleep_offset + "time.sleep(1)".len())
                    .try_into()
                    .unwrap(),
            },
        );
        let propagation = propagate_blocking(&mut graph);
        let warnings = vec![
            AnalysisWarning::Adapter {
                path: None,
                error: "zeta".to_string(),
            },
            AnalysisWarning::SyntaxError {
                path: path.clone(),
                error: "alpha".to_string(),
            },
            AnalysisWarning::Adapter {
                path: Some(path.clone()),
                error: "beta".to_string(),
            },
        ];

        let json = report_json(&graph, &propagation, &path, source, &warnings);
        let diagnostics = json["diagnostics"].as_array().expect("diagnostics array");
        assert_eq!(diagnostics[0]["chain"][0]["function"], "zed");
        assert_eq!(diagnostics[1]["chain"][0]["function"], "alpha");
        assert_eq!(diagnostics[0]["primary_location"]["line"], 2);
        assert_eq!(diagnostics[1]["primary_location"]["line"], 4);
        assert_eq!(
            json["warnings"],
            json!([
                {"kind": "adapter", "message": "adapter warning: zeta"},
                {"kind": "syntax", "message": "Syntax error: alpha", "file": "main.py"},
                {"kind": "adapter", "message": "adapter warning: beta", "file": "main.py"}
            ])
        );
    }

    #[test]
    fn reporter_diagnostics_classify_property_and_dunder_edges() {
        let source = "async def dunder_handler():\n    str(obj)\nasync def property_handler():\n    obj.data\ndef __str__():\n    time.sleep(1)\ndef data():\n    time.sleep(1)\n";
        let path = Utf8PathBuf::from("/workspace/main.py");
        let mut graph = CallGraph::default();
        let dunder_handler = function(
            &mut graph,
            "dunder_handler",
            true,
            BlockingStatus::Unknown,
            loc(source, "dunder_handler"),
        );
        let property_handler = function(
            &mut graph,
            "property_handler",
            true,
            BlockingStatus::Unknown,
            loc(source, "property_handler"),
        );
        let dunder = function(
            &mut graph,
            "Thing.__str__",
            false,
            BlockingStatus::Unknown,
            loc(source, "__str__"),
        );
        let property = function(
            &mut graph,
            "Thing.data",
            false,
            BlockingStatus::Unknown,
            loc(source, "data"),
        );
        let sleep = external(&mut graph, "time.sleep");
        call(
            &mut graph,
            dunder_handler,
            dunder,
            EdgeKind::ImplicitDunder,
            loc(source, "str(obj)"),
        );
        call(
            &mut graph,
            property_handler,
            property,
            EdgeKind::PropertyAccess,
            loc(source, "obj.data"),
        );
        call(
            &mut graph,
            dunder,
            sleep,
            EdgeKind::DirectCall,
            loc(source, "time.sleep(1)"),
        );
        let second_sleep_offset = source.rfind("time.sleep(1)").expect("second sleep");
        call(
            &mut graph,
            property,
            sleep,
            EdgeKind::DirectCall,
            SourceLocation {
                start: second_sleep_offset.try_into().unwrap(),
                end: (second_sleep_offset + "time.sleep(1)".len())
                    .try_into()
                    .unwrap(),
            },
        );
        let propagation = propagate_blocking(&mut graph);

        let json = report_json(&graph, &propagation, &path, source, &[]);
        let diagnostics = json["diagnostics"].as_array().unwrap();
        let codes = diagnostics
            .iter()
            .map(|diagnostic| diagnostic["code"].as_str().unwrap())
            .collect::<Vec<_>>();
        let messages = diagnostics
            .iter()
            .map(|diagnostic| diagnostic["message"].as_str().unwrap())
            .collect::<Vec<_>>();

        assert_eq!(codes, vec!["STRATO004", "STRATO003"]);
        assert_eq!(
            messages,
            vec![
                "Async function 'dunder_handler' calls blocking dunder method 'Thing.__str__'",
                "Async function 'property_handler' accesses blocking property 'Thing.data'",
            ]
        );
    }

    #[test]
    fn reporter_diagnostics_unknown_or_sync_only_reasons_are_silent() {
        let source =
            "def sync_only():\n    time.sleep(1)\nasync def unknown_handler():\n    unresolved()\n";
        let path = Utf8PathBuf::from("/workspace/main.py");
        let mut graph = CallGraph::default();
        let sync_only = function(
            &mut graph,
            "sync_only",
            false,
            BlockingStatus::Unknown,
            loc(source, "sync_only"),
        );
        let sleep = external(&mut graph, "time.sleep");
        call(
            &mut graph,
            sync_only,
            sleep,
            EdgeKind::DirectCall,
            loc(source, "time.sleep(1)"),
        );
        let propagation = propagate_blocking(&mut graph);

        let json = report_json(&graph, &propagation, &path, source, &[]);

        assert_eq!(json["diagnostics"], json!([]));
        assert_eq!(json["warnings"], json!([]));
    }
}
