//! Deterministic diagnostic reporting from propagated blocking facts.

use std::{cmp::Ordering, collections::BTreeMap};

use camino::{Utf8Path, Utf8PathBuf};
use serde::Serialize;
use serde_json::Value;

use crate::{
    graph::{CallGraph, EdgeKind, NodeId},
    propagator::{BlockingReason, ChainLink, PropagationResult},
    types::{
        AnalysisWarning, BlockingDatabase, DiagnosticSeverity, FileKind, FileSyntax,
        InterventionStrategy, SourceLocation,
    },
};

/// JSON schema version emitted by the core reporter.
pub const REPORT_VERSION: &str = "1.0";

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

/// A single blocking diagnostic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    /// Extra entry paths to this same intervention and terminal site.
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
    /// Remediation help text.
    pub help: String,
    /// Intervention strategy used for primary-location selection.
    pub intervention_strategy: ReportInterventionStrategy,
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

/// JSON intervention-strategy label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ReportInterventionStrategy {
    /// Deepest first-party call-site strategy.
    #[serde(rename = "first-party-deepest")]
    FirstPartyDeepest,
    /// Async boundary strategy.
    #[serde(rename = "async-boundary")]
    AsyncBoundary,
}

impl From<InterventionStrategy> for ReportInterventionStrategy {
    fn from(value: InterventionStrategy) -> Self {
        match value {
            InterventionStrategy::FirstPartyDeepest => Self::FirstPartyDeepest,
            InterventionStrategy::AsyncBoundary => Self::AsyncBoundary,
        }
    }
}

/// 1-indexed JSON source location.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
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

/// A recoverable analysis warning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReportWarning {
    /// Human-readable warning message.
    pub message: String,
    /// Project-relative file path when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

/// Inputs required to build a deterministic report.
#[derive(Clone, Copy)]
pub struct ReportInput<'a> {
    /// Project root used for relative output paths.
    pub project_root: &'a Utf8Path,
    /// Final call graph after propagation.
    pub graph: &'a CallGraph,
    /// SCC propagation facts.
    pub propagation: &'a PropagationResult,
    /// Syntax facts for first-party location ownership.
    pub syntax_by_path: &'a BTreeMap<Utf8PathBuf, FileSyntax>,
    /// Source text by path for byte-offset to 1-indexed coordinate conversion.
    pub source_text_by_path: &'a BTreeMap<Utf8PathBuf, String>,
    /// Effective blocking database for help text.
    pub blocking_database: &'a BlockingDatabase,
    /// Recoverable warnings collected by earlier phases.
    pub warnings: &'a [AnalysisWarning],
    /// Configured diagnostic severity.
    pub severity: DiagnosticSeverity,
    /// Configured intervention strategy.
    pub intervention_strategy: InterventionStrategy,
}

/// Convert propagated blocking facts into deterministic output-facing diagnostics.
#[must_use]
pub fn build_report(input: ReportInput<'_>) -> Report {
    build_report_with_options(input, false)
}

/// Group by both intervention and terminal site before allocating full diagnostics.
/// This keeps distinct blockers in a shared getter separate.
pub(crate) fn build_report_with_options(input: ReportInput<'_>, group: bool) -> Report {
    let context = ReportContext::new(&input);
    let mut diagnostics = Vec::new();
    let mut groups = BTreeMap::new();
    for (&entry, reasons) in &input.propagation.blocking_reasons {
        for reason in reasons {
            if !group {
                diagnostics.extend(diagnostic_for_reason(entry, reason, &input, &context));
                continue;
            }
            let Some(chain) = async_first_party_chain(reason) else {
                continue;
            };
            let code = classify_error_code(chain);
            let Some(primary) = select_primary_link(chain, code, input.intervention_strategy)
            else {
                continue;
            };
            let key = (code, primary, chain.last(), reason.root_cause);
            let (best, sample, count) = groups.entry(key).or_insert((entry, reason, 0));
            *count += 1;
            if chain.len() < sample.chain_links.len() {
                *best = entry;
                *sample = reason;
            }
        }
    }
    for (entry, reason, count) in groups.into_values() {
        if let Some(mut diagnostic) = diagnostic_for_reason(entry, reason, &input, &context) {
            diagnostic.additional_paths = std::num::NonZeroUsize::new(count - 1);
            diagnostics.push(diagnostic);
        }
    }
    diagnostics.sort_by(compare_diagnostics);
    diagnostics.dedup();

    let mut warnings = input
        .warnings
        .iter()
        .map(|warning| report_warning(warning, input.project_root))
        .collect::<Vec<_>>();
    warnings.sort_by(compare_warnings);
    warnings.dedup();

    Report {
        version: REPORT_VERSION,
        diagnostics,
        warnings,
    }
}

struct ReportContext {
    definitions: BTreeMap<String, DefinitionLocation>,
    stub_origins: BTreeMap<String, ReportLocation>,
    line_starts: BTreeMap<Utf8PathBuf, Vec<usize>>,
}

impl ReportContext {
    fn new(input: &ReportInput<'_>) -> Self {
        let mut definitions = BTreeMap::new();
        let line_starts = input
            .source_text_by_path
            .iter()
            .map(|(path, source)| {
                let starts = std::iter::once(0)
                    .chain(source.match_indices('\n').map(|(offset, _)| offset + 1))
                    .collect();
                (path.clone(), starts)
            })
            .collect::<BTreeMap<_, Vec<usize>>>();
        for (path, syntax) in input.syntax_by_path {
            if syntax.kind == FileKind::Stub {
                continue;
            }
            for function in &syntax.functions {
                if let Some(location) = location_for(
                    path,
                    function.location,
                    input.project_root,
                    input.source_text_by_path,
                    &line_starts,
                ) {
                    let identity = crate::types::definition_key(path, function);
                    let definition = DefinitionLocation {
                        path: path.clone(),
                        display_name: first_party_display_name(
                            path,
                            input.project_root,
                            &function.qualified_name,
                            function.is_async,
                        ),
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
        Self {
            definitions,
            stub_origins,
            line_starts,
        }
    }
}

#[derive(Clone)]
struct DefinitionLocation {
    path: Utf8PathBuf,
    display_name: String,
    location: ReportLocation,
    is_async: bool,
}

fn diagnostic_for_reason(
    node_id: NodeId,
    reason: &BlockingReason,
    input: &ReportInput<'_>,
    context: &ReportContext,
) -> Option<Diagnostic> {
    let chain = async_first_party_chain(reason)?;
    if input.graph.nodes().get(node_id.0)?.identity != chain[0].function_name {
        return None;
    }

    let code = classify_error_code(chain);
    let primary_link = select_primary_link(chain, code, input.intervention_strategy)?;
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
    let help = help_text(
        code,
        input.graph.database_name(reason.root_cause),
        input.blocking_database,
    );

    Some(Diagnostic {
        additional_paths: None,
        code,
        severity: input.severity.into(),
        message: message_text(code, &chain[0].function_name, message_subject),
        primary_location,
        related_locations,
        chain: diagnostic_chain,
        help,
        intervention_strategy: input.intervention_strategy.into(),
    })
}

fn adjust_bare_property_location(
    location: &mut ReportLocation,
    link: &ChainLink,
    input: &ReportInput<'_>,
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
    let Some(source_line) = source[start..].lines().next() else {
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
    if chain.len() == 1 && chain[0].is_async {
        ErrorCode::Strato001
    } else {
        ErrorCode::Strato002
    }
}

fn select_primary_link(
    chain: &[ChainLink],
    code: ErrorCode,
    strategy: InterventionStrategy,
) -> Option<&ChainLink> {
    match code {
        ErrorCode::Strato003 => chain
            .iter()
            .find(|link| link.edge_kind == EdgeKind::PropertyAccess),
        ErrorCode::Strato004 => chain
            .iter()
            .find(|link| link.edge_kind == EdgeKind::ImplicitDunder),
        ErrorCode::Strato001 | ErrorCode::Strato002 => match strategy {
            InterventionStrategy::FirstPartyDeepest => chain
                .iter()
                .rev()
                .find(|link| link.is_first_party && link.call_site_location.is_some())
                .or_else(|| chain.first()),
            InterventionStrategy::AsyncBoundary => select_async_boundary(chain),
        },
    }
}

fn select_async_boundary(chain: &[ChainLink]) -> Option<&ChainLink> {
    chain
        .windows(2)
        .find_map(|window| (window[0].is_async && !window[1].is_async).then_some(&window[0]))
        .or_else(|| chain.last())
}

fn location_for_link(
    link: &ChainLink,
    project_root: &Utf8Path,
    source_text_by_path: &BTreeMap<Utf8PathBuf, String>,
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
    let mut entries = chain
        .iter()
        .map(|link| {
            chain_entry(
                &link.function_name,
                link.is_async,
                link.is_first_party,
                context,
            )
        })
        .collect::<Vec<_>>();
    entries.push(chain_entry(root_name, false, false, context));
    entries
}

fn chain_entry(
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
            is_first_party: true,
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
    input: &ReportInput<'_>,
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
                    let mut location = definition.location.clone();
                    location.column = 1;
                    locations.push(related(
                        &location,
                        format!("{} defined here", definition.display_name),
                    ));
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
        AnalysisWarning::SyntaxError { path, error } => {
            let file = relative_path(path, project_root);
            ReportWarning {
                message: format!("Syntax error: {error}"),
                file: Some(file),
            }
        }
        AnalysisWarning::Adapter { path, error } => ReportWarning {
            message: format!("adapter warning: {error}"),
            file: path.as_ref().map(|path| relative_path(path, project_root)),
        },
        AnalysisWarning::General { path, message } => ReportWarning {
            message: message.clone(),
            file: path.as_ref().map(|path| relative_path(path, project_root)),
        },
    }
}

fn location_for(
    path: &Utf8Path,
    source_location: SourceLocation,
    project_root: &Utf8Path,
    source_text_by_path: &BTreeMap<Utf8PathBuf, String>,
    line_starts: &BTreeMap<Utf8PathBuf, Vec<usize>>,
) -> Option<ReportLocation> {
    let source = source_text_by_path.get(path)?;
    let starts = line_starts.get(path)?;
    let offset = usize::try_from(source_location.start).ok()?;
    let line = starts.partition_point(|start| *start <= offset);
    let column = source.get(starts[line - 1]..offset)?.chars().count() + 1;
    Some(ReportLocation {
        file: relative_path(path, project_root),
        line,
        column,
        end_line: None,
        end_column: None,
    })
}

pub(crate) fn relative_path(path: &Utf8Path, project_root: &Utf8Path) -> String {
    // Keep sibling stub/source directories project-relative as well. Only
    // distinct filesystem roots (e.g. Windows drive letters) need full paths.
    for (levels, ancestor) in project_root.ancestors().enumerate() {
        if let Ok(suffix) = path.strip_prefix(ancestor) {
            return format!(
                "{}{}",
                "../".repeat(levels),
                suffix.as_str().replace('\\', "/")
            );
        }
    }
    path.as_str().replace('\\', "/")
}

fn first_party_display_name(
    path: &Utf8Path,
    project_root: &Utf8Path,
    qualified_name: &str,
    is_async: bool,
) -> String {
    if is_async {
        return display_name(qualified_name);
    }
    let relative = path.strip_prefix(project_root).unwrap_or(path);
    let stem_path = relative.with_extension("");
    let module = stem_path.as_str().replace('\\', "/").replace('/', ".");
    let module = module.strip_suffix(".__init__").unwrap_or(&module);
    if module == "main"
        || module.rsplit('.').next() == Some("main")
        || qualified_name.starts_with(&format!("{module}."))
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
            FileKind, FileSyntax, FunctionSyntax, InterventionStrategy, SourceLocation,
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
            intervention_strategy: InterventionStrategy::FirstPartyDeepest,
        })
        .to_json_value()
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
                "version": "1.0",
                "diagnostics": [{
                    "code": "STRATO002",
                    "severity": "error",
                    "message": "Transitive blocking call reachable from async context",
                    "primary_location": {"file": "main.py", "line": 5, "column": 5},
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
                    "help": "Offload the synchronous call at the async boundary or convert the chain to async. Use asyncio.sleep()",
                    "intervention_strategy": "first-party-deepest"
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
                {"message": "adapter warning: zeta"},
                {"message": "Syntax error: alpha", "file": "main.py"},
                {"message": "adapter warning: beta", "file": "main.py"}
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
