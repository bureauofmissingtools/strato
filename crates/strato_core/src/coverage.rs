//! Explain what this run analyzed and why it passed or failed.
use std::collections::{BTreeMap, BTreeSet};

use crate::{
    reporter::{Report, ReportInput, relative_path},
    types::{
        AnalysisWarning, DiagnosticSeverity, FileKind, FileManifest, SemanticFacts, StratoConfig,
    },
};
use serde::Serialize;

/// A one-based Unicode source position.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Position {
    /// Source line.
    pub line: usize,
    /// Source column.
    pub column: usize,
}

/// A skipped call and, for implicit dispatch, the protocol being attempted.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct UnresolvedCall {
    /// Start of the operation in the source file.
    #[serde(flatten)]
    pub position: Position,
    /// Method skipped because the receiver could not be determined.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub implicit_operation: Option<String>,
}

/// Source-independent comparison hints emitted only on expanded check reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CallOrigin {
    /// One-based Unicode start of a call.
    #[serde(flatten)]
    pub position: Position,
    /// A unique dotted callee within a single async definition, hashed with its owner.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callee: Option<String>,
    /// Hash of an observed blocking call expression, independent of helper ownership.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expression: Option<String>,
}

/// Run-local coverage counters and inventory. Paths are project relative.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct Coverage {
    /// Target used by semantic analysis.
    pub python_version: String,
    /// Effective import roots.
    pub source_roots: Vec<String>,
    /// Paths matching input selections, before adding other project sources.
    pub selected_files: BTreeSet<String>,
    /// Sources that completed parsing and semantic analysis without a file-level error.
    pub analyzed_files: BTreeSet<String>,
    /// Sources with syntax or analysis errors.
    pub failed_files: BTreeSet<String>,
    /// Resolved stub paths.
    pub stub_files: BTreeSet<String>,
    /// External implementations and stubs consulted for this run.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub dependency_files: BTreeSet<String>,
    /// Files and subtrees outside the graph, with reasons.
    pub skipped: BTreeMap<String, String>,
    /// Total source files attempted, including those with parse errors.
    pub source_files: usize,
    /// Number of calls with no proven target.
    pub unresolved_calls: usize,
    /// Positions of calls that could not be resolved.
    pub unresolved_sites: BTreeMap<String, Vec<UnresolvedCall>>,
    /// Attribution hints for unresolved async calls and blocking expressions.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub call_origins: BTreeMap<String, Vec<CallOrigin>>,
    /// Missing imports, including imports partially modeled by the built-in database.
    pub unresolved_imports: BTreeMap<String, BTreeSet<String>>,
    /// Local sources outside selection grouped by referring file.
    pub omitted_local_files: BTreeMap<String, BTreeSet<String>>,
    /// Explicit runtime dispatch assumptions applied to the graph.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub property_dispatch: BTreeSet<crate::types::PropertyDispatch>,
    /// Installed distributions with version-specific rules in this build.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub library_overrides: BTreeMap<String, crate::overrides::Selection>,
    /// Resolver paths for coverage inspection. Keep machine-specific paths out of check and impact reports.
    #[serde(skip)]
    pub site_packages: Option<Vec<camino::Utf8PathBuf>>,
    /// Number of recoverable warnings.
    pub warning_count: usize,
    /// Number of intervention records removed by inline waivers.
    pub waived: usize,
    /// Number of intervention records already in the baseline.
    pub baselined: usize,
    /// Number of unsuppressed entry paths, independent of grouping.
    pub findings: usize,
    /// Reasons the configured gate rejected this run.
    pub policy_failures: Vec<&'static str>,
}

impl Coverage {
    pub(crate) fn collect(
        manifest: &FileManifest,
        facts: &SemanticFacts,
        warnings: &mut Vec<AnalysisWarning>,
    ) -> Self {
        let relative = |path: &camino::Utf8PathBuf| relative_path(path, &manifest.config.root);
        let mut output = Self {
            python_version: manifest.config.python_version.clone(),
            property_dispatch: manifest.config.property_dispatch.clone(),
            source_roots: manifest
                .source_roots
                .iter()
                .map(relative)
                .map(|p| if p.is_empty() { ".".into() } else { p })
                .collect(),
            selected_files: manifest.selected_paths.iter().map(relative).collect(),
            skipped: manifest
                .skipped
                .iter()
                .map(|(path, why)| (relative(path), why.clone()))
                .collect(),
            unresolved_calls: facts.unresolved_calls,
            unresolved_imports: facts
                .unresolved_imports
                .iter()
                .map(|(path, names)| (relative(path), names.clone()))
                .collect(),
            ..Self::default()
        };
        let failed = warnings
            .iter()
            .filter_map(|w| match w {
                AnalysisWarning::SyntaxError { path, .. }
                | AnalysisWarning::Adapter {
                    path: Some(path), ..
                } => Some(path),
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        for file in &manifest.files {
            let path = relative(&file.path);
            if file.kind == FileKind::Stub {
                output.stub_files.insert(path);
                continue;
            }
            output.source_files += 1;
            if failed.contains(&file.path) {
                output.failed_files.insert(path.clone());
            } else {
                output.analyzed_files.insert(path.clone());
            }
            if let Some(sites) = facts.unresolved_sites.get(&file.path) {
                let starts = std::iter::once(0)
                    .chain(file.source.match_indices('\n').map(|(i, _)| i + 1))
                    .collect::<Vec<_>>();
                let mut positions = sites
                    .iter()
                    .map(|s| {
                        let offset = s.location.start as usize;
                        let line = starts.partition_point(|&i| i <= offset);
                        let column = file.source[starts[line - 1]..offset].chars().count() + 1;
                        UnresolvedCall {
                            position: Position { line, column },
                            implicit_operation: s.implicit_operation.clone(),
                        }
                    })
                    .collect::<Vec<_>>();
                positions.sort();
                output.unresolved_sites.insert(path, positions);
            }
        }
        for (importer, targets) in &facts.unselected_definitions {
            for target in targets {
                if (target.starts_with(&manifest.config.root)
                    || manifest
                        .source_roots
                        .iter()
                        .any(|root| target.starts_with(root)))
                    && !target
                        .iter()
                        .any(|c| matches!(c, "site-packages" | "dist-packages" | ".venv" | "venv"))
                {
                    let omitted = relative(target);
                    warnings.push(AnalysisWarning::Coverage {
                        path: Some(importer.clone()),
                        message: format!(
                            "Skipped local definition: {omitted} is outside the analyzed sources"
                        ),
                    });
                    output
                        .omitted_local_files
                        .entry(relative(importer))
                        .or_default()
                        .insert(omitted);
                }
            }
        }
        output
    }

    /// Attach just enough lexical evidence to compare independent check artifacts.
    /// Skip ambiguous callee names, including repeated calls in the same scope.
    pub(crate) fn add_call_origins(&mut self, report: &Report, input: &ReportInput<'_>) {
        let mut terminals = BTreeMap::<_, BTreeSet<_>>::new();
        for d in &report.diagnostics {
            let loc = &d.terminal_location;
            terminals
                .entry(&loc.file)
                .or_default()
                .insert((loc.line, loc.column));
        }
        for (path, syntax) in input.syntax_by_path {
            let file = relative_path(path, input.project_root);
            let observed = terminals.get(&file);
            let unresolved = self.unresolved_sites.get(&file);
            if observed.is_none() && unresolved.is_none() {
                continue;
            }
            let Some(source) = input.source_text_by_path.get(path) else {
                continue;
            };
            let starts = std::iter::once(0)
                .chain(source.match_indices('\n').map(|(i, _)| i + 1))
                .collect::<Vec<_>>();
            let asynchronous: BTreeSet<_> = syntax
                .functions
                .iter()
                .filter(|f| f.is_async)
                .map(|f| f.qualified_name.as_str())
                .collect();
            let calls = syntax
                .call_sites
                .iter()
                .map(|c| {
                    let owner = c.enclosing_qualified_name.as_deref()?;
                    let (callee, _) = c.expression.split_once('(')?;
                    let callee = callee.trim();
                    (asynchronous.contains(owner)
                        && callee.split('.').all(|part| {
                            !part.is_empty()
                                && part.chars().all(|ch| ch.is_alphanumeric() || ch == '_')
                        }))
                    .then_some((owner, callee))
                })
                .collect::<Vec<_>>();
            let mut counts = BTreeMap::new();
            for key in calls.iter().flatten() {
                *counts.entry(*key).or_insert(0) += 1;
            }
            let mut origins = BTreeMap::new();
            for (c, key) in syntax.call_sites.iter().zip(calls) {
                let offset = c.location.start as usize;
                let line = starts.partition_point(|&i| i <= offset);
                let column = source[starts[line - 1]..offset].chars().count() + 1;
                let pos = (line, column);
                let terminal = observed.is_some_and(|sites| sites.contains(&pos));
                let unknown = unresolved.is_some_and(|sites| {
                    sites
                        .binary_search_by_key(&pos, |p| (p.position.line, p.position.column))
                        .is_ok()
                });
                if !terminal && !unknown {
                    continue;
                }
                let callee = key.filter(|k| counts[k] == 1).map(|(owner, name)| {
                    strato_cache::sha256_hex(format!("{owner}\0{name}").as_bytes())
                });
                if terminal || callee.is_some() {
                    let value = CallOrigin {
                        position: Position { line, column },
                        callee,
                        expression: terminal
                            .then(|| strato_cache::sha256_hex(c.expression.as_bytes())),
                    };
                    // Chained calls can share a start. Do not guess which one matched.
                    origins
                        .entry(pos)
                        .and_modify(|v| *v = None)
                        .or_insert(Some(value));
                }
            }
            let origins = origins.into_values().flatten().collect::<Vec<_>>();
            if !origins.is_empty() {
                self.call_origins.insert(file, origins);
            }
        }
    }

    pub(crate) fn evaluate(
        &mut self,
        config: &StratoConfig,
        report: &Report,
        gate_findings: bool,
    ) -> i32 {
        self.findings = report
            .diagnostics
            .iter()
            .map(|d| 1 + d.additional_paths.map_or(0, std::num::NonZeroUsize::get))
            .sum();
        self.evaluate_policy(config, &report.warnings, gate_findings)
    }

    pub(crate) fn evaluate_policy(
        &mut self,
        config: &StratoConfig,
        warnings: &[crate::reporter::ReportWarning],
        gate_findings: bool,
    ) -> i32 {
        self.warning_count = warnings.len();
        let has_warnings = warnings
            .iter()
            .any(|w| w.kind != crate::reporter::WarningKind::LibraryOverride);
        if self.analyzed_files.is_disjoint(&self.selected_files) {
            self.policy_failures.push("no_analyzable_sources");
            return 3;
        }
        if config.fail_on_warning && (has_warnings || !self.unresolved_imports.is_empty()) {
            self.policy_failures.push("analysis_warnings");
        }
        if config.fail_on_unresolved && self.unresolved_calls > 0 {
            self.policy_failures.push("unresolved_calls");
        }
        if gate_findings
            && (config.severity == DiagnosticSeverity::Error
                || config.fail_on == DiagnosticSeverity::Warning)
            && self.findings > config.max_findings
        {
            self.policy_failures.push("findings");
        }
        i32::from(!self.policy_failures.is_empty())
    }
}
