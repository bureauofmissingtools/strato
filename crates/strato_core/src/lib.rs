//! Core pipeline for the Strato analyzer.

use std::{collections::BTreeMap, path::PathBuf};

use camino::Utf8PathBuf;
use reporter::{Report, ReportInput, build_report_with_options};
use thiserror::Error;
use types::{AnalysisWarning, FileSyntax};

pub mod annotator;
pub mod context;
pub mod coverage;
pub mod database;
mod dependencies;
pub mod discovery;
pub mod graph;
pub mod graph_builder;
pub mod impact;
pub mod overrides;
pub mod parser;
mod policy;
pub mod propagator;
pub mod reporter;
mod rules;
pub mod semantics;
pub mod starvation;
pub mod types;

pub use impact::analyze_impact;

/// Strato version used for cache compatibility.
pub const STRATO_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Errors returned by the analysis pipeline.
#[derive(Debug, Error)]
pub enum AnalysisError {
    /// Discovery failed before full analysis could start.
    #[error(transparent)]
    Discovery(#[from] discovery::DiscoverError),
    /// Parsing setup failed before recoverable file warnings could be emitted.
    #[error(transparent)]
    Parse(#[from] parser::ParseError),
    /// Semantic analysis setup failed before recoverable file warnings could be emitted.
    #[error(transparent)]
    Semantic(#[from] semantics::SemanticError),
    /// Source text could not be read for report coordinate conversion.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// Cache storage failed.
    #[error(transparent)]
    Cache(#[from] strato_cache::StorageError),
}

/// Configuration source for an analysis run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigSource {
    /// Auto-discover configuration from pyproject.toml, falling back to built-in defaults.
    Defaults,
    /// Use built-in defaults only.
    BuiltInDefaults,
    /// Load configuration from this path.
    Path(PathBuf),
}

/// Options for one analysis run.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct AnalysisOptions {
    /// Compare unsuppressed paths with their call expressions.
    pub comparison: bool,
    /// Treat public async APIs as independent roots.
    pub public_api: bool,
    /// Disable expansion to the surrounding project.
    pub selected_only: bool,
    /// Include Git-ignored files under the selected roots.
    pub no_gitignore: bool,
    /// Baseline to compare against, relative to the working directory.
    pub baseline: Option<PathBuf>,
    /// Record all current interventions as a new baseline.
    pub write_baseline: Option<PathBuf>,
    /// Minimum severity that counts towards the findings budget.
    pub fail_on: Option<types::DiagnosticSeverity>,
    /// Reject any analysis warning.
    pub fail_on_warning: bool,
    /// Reject unresolved calls.
    pub fail_on_unresolved: bool,
    /// Override the number of findings permitted before failing.
    pub max_findings: Option<usize>,
    /// Configuration source.
    pub config: ConfigSource,
    /// Override diagnostic intervention strategy.
    pub intervention_strategy: Option<types::InterventionStrategy>,
    /// Override diagnostic severity.
    pub severity: Option<types::DiagnosticSeverity>,
    /// Override output format in effective config.
    pub output_format: Option<types::OutputFormat>,
    /// Override cache use for this run.
    pub cache_enabled: Option<bool>,
    /// Clear the cache before analysis.
    pub clear_cache: bool,
    /// Override first-party module detection.
    pub first_party_modules: Option<Vec<String>>,
    /// Combine entry paths sharing the same primary and terminal locations.
    pub group_by_site: bool,
    /// Explicit directories containing installed distribution metadata.
    pub site_packages: Vec<PathBuf>,
    /// Override Python version.
    pub python_version: Option<String>,
}

impl AnalysisOptions {
    /// Return options using auto-discovered configuration and no CLI overrides.
    #[must_use]
    pub const fn defaults() -> Self {
        Self {
            comparison: false,
            selected_only: false,
            public_api: false,
            no_gitignore: false,
            baseline: None,
            write_baseline: None,
            fail_on: None,
            fail_on_warning: false,
            fail_on_unresolved: false,
            max_findings: None,
            config: ConfigSource::Defaults,
            intervention_strategy: None,
            severity: None,
            output_format: None,
            cache_enabled: None,
            clear_cache: false,
            first_party_modules: None,
            group_by_site: false,
            site_packages: Vec::new(),
            python_version: None,
        }
    }
}

/// Settings needed to compare reports without persisting local checkout paths.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct ScanMetadata {
    /// Build version producing this report.
    pub strato_version: String,
    /// Each diagnostic describes one path.
    pub all_paths: bool,
    /// Scan included the project root without selection filters.
    pub full_project: bool,
    /// A baseline was configured or created.
    pub baseline: bool,
    /// Public async APIs are treated as independent roots.
    pub public_api: bool,
    /// Digest of rules and selection policy, independent of presentation and gate settings.
    pub config_fingerprint: String,
}

impl ScanMetadata {
    fn new(config: &types::StratoConfig, options: &AnalysisOptions, full_root: bool) -> Self {
        let stubs = config
            .stub_paths
            .iter()
            .map(|p| reporter::relative_path(p, &config.root))
            .collect::<Vec<_>>();
        let policy = (
            &config.blocking,
            &config.executor_wrappers,
            &config.exclude,
            config.respect_gitignore,
            stubs,
            options.public_api,
        );
        Self {
            strato_version: STRATO_VERSION.to_owned(),
            all_paths: !options.group_by_site,
            full_project: full_root
                && !options.selected_only
                && options.first_party_modules.is_none(),
            baseline: config.baseline.is_some()
                || options.baseline.is_some()
                || options.write_baseline.is_some(),
            public_api: options.public_api,
            config_fingerprint: strato_cache::sha256_hex(
                &serde_json::to_vec(&policy).expect("serializable scan policy"),
            ),
        }
    }
}

/// Result of one analysis run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalysisOutput {
    /// Scan identity and options for comparing exposures.
    pub scan: ScanMetadata,
    /// Absolute project root for consumers that need to rebase paths.
    pub project_root: Utf8PathBuf,
    /// Selection, coverage and gate results for machine-readable output.
    pub coverage: coverage::Coverage,
    /// Effective output format after applying CLI overrides.
    pub output_format: types::OutputFormat,
    /// Process-style exit code.
    pub exit_code: i32,
    /// Typed diagnostics and warnings, serializable as the v1 JSON report.
    pub report: Report,
    /// Number of source files analyzed.
    pub source_files: usize,
    /// Number of call expressions without a resolved target.
    pub unresolved_calls: usize,
    /// Source lines for text rendering, keyed by relative file and one-based line.
    pub excerpts: BTreeMap<(String, usize), String>,
}

/// Analyze a file or directory with explicit options.
pub fn analyze_path_with_options(
    path: impl AsRef<std::path::Path>,
    options: &AnalysisOptions,
) -> Result<AnalysisOutput, AnalysisError> {
    analyze_paths_with_options(&[path], options)
}

/// Analyze selected files and directories in a single project call graph.
pub fn analyze_paths_with_options(
    paths: &[impl AsRef<std::path::Path>],
    options: &AnalysisOptions,
) -> Result<AnalysisOutput, AnalysisError> {
    with_analysis(paths, options, |mut run| {
        check(&mut run, options, options.write_baseline.is_none(), paths)
    })
}

/// Inspect the effective settings and coverage for a check. Findings are
/// counted, but only coverage gates determine the status. Never write a baseline.
pub fn diagnose_paths(
    paths: &[impl AsRef<std::path::Path>],
    options: &AnalysisOptions,
) -> Result<(types::StratoConfig, AnalysisOutput), AnalysisError> {
    if options.write_baseline.is_some() {
        return Err(discovery::DiscoverError::Config {
            message: "Use strato check to write a baseline".into(),
        }
        .into());
    }
    with_analysis(paths, options, |mut run| {
        let config = run.config.clone();
        Ok((config, check(&mut run, options, false, paths)?))
    })
}

fn check(
    run: &mut AnalysisRun<'_>,
    options: &AnalysisOptions,
    gate_findings: bool,
    paths: &[impl AsRef<std::path::Path>],
) -> Result<AnalysisOutput, AnalysisError> {
    let input = run.input;
    let config = run.config;
    let limited = run.limited;
    let filter = &mut run.filter;
    let mut coverage = std::mem::take(&mut run.coverage);
    let unresolved_calls = coverage.unresolved_calls;
    let filtering = filter.active();
    let mut keep = |d: &reporter::Diagnostic| filter.include(d);
    let report = build_report_with_options(
        input,
        options.group_by_site,
        limited.then_some(&coverage.selected_files),
        if filtering { Some(&mut keep) } else { None },
        options.comparison,
    );
    let excerpts = source_excerpts(config, &report, input.source_text_by_path);
    if !options.group_by_site && config.output_format == types::OutputFormat::Json {
        coverage.add_call_origins(&report, &input);
    }
    coverage.waived = filter.waived;
    coverage.baselined = filter.baselined;
    let exit_code = coverage.evaluate(config, &report, gate_findings);
    if let Some(path) = &options.write_baseline
        && exit_code == 0
    {
        filter.save(path)?;
    }

    let full_root = !limited
        && paths.iter().any(|p| {
            p.as_ref()
                .canonicalize()
                .is_ok_and(|path| path == config.root.as_std_path())
        });
    Ok(AnalysisOutput {
        scan: ScanMetadata::new(config, options, full_root),
        project_root: config.root.clone(),
        source_files: coverage.source_files,
        coverage,
        output_format: config.output_format,
        exit_code,
        unresolved_calls,
        report,
        excerpts,
    })
}

// Borrow all in-memory graph and source data for one consumer. Neither command
// needs to retain ty, serialize the graph, or run discovery a second time.
struct AnalysisRun<'a> {
    input: ReportInput<'a>,
    config: &'a types::StratoConfig,
    filter: policy::Filter,
    coverage: coverage::Coverage,
    limited: bool,
}

// Keep the Ruff/ty query phase shared, while letting each analysis extract
// its own run-local facts before releasing the facade.
struct ProjectGraph {
    manifest: types::FileManifest,
    syntax_by_path: BTreeMap<Utf8PathBuf, FileSyntax>,
    graph: graph::CallGraph,
    warnings: Vec<AnalysisWarning>,
    coverage: coverage::Coverage,
}

fn prepare_project<T>(
    paths: &[impl AsRef<std::path::Path>],
    options: &AnalysisOptions,
    collect: impl FnOnce(
        &types::FileManifest,
        &parser::ParsedProject,
        &mut Vec<AnalysisWarning>,
    ) -> Result<T, AnalysisError>,
) -> Result<(ProjectGraph, T), AnalysisError> {
    let mut manifest = discovery::discover_paths(paths, options)?;
    apply_overrides(&mut manifest.config, options)?;
    if options.clear_cache {
        strato_cache::CacheStorage::new(manifest.config.cache_dir.clone()).clear()?;
    }

    let mut parsed = if manifest.config.cache_enabled {
        parser::parse_project_with_cache(&manifest)?
    } else {
        parser::parse_project(&manifest)?
    };
    let mut warnings = std::mem::take(&mut manifest.warnings);
    let site_packages = parsed.facade.site_packages();
    let libraries = overrides::select(
        &mut parsed.facade,
        &mut manifest,
        options,
        &mut warnings,
        &site_packages,
    )?;
    let mut semantics = semantics::analyze_semantics(&parsed)?;
    // The remaining stages use only Strato facts. Release Salsa before building
    // potentially large graph explanations and output.
    let extra = collect(&manifest, &parsed, &mut warnings)?;
    let dependencies = dependencies::load(
        &mut parsed,
        &mut manifest,
        &mut semantics,
        site_packages.as_deref().unwrap_or_default(),
        &mut warnings,
    );
    drop(parsed.facade);
    warnings.extend(parsed.warnings);
    warnings.extend(semantics.warnings.clone());
    warnings.extend(derived_warnings(
        &parsed.syntax_by_path,
        &semantics,
        &manifest.config,
    ));
    let mut coverage = coverage::Coverage::collect(&manifest, &semantics, &mut warnings);
    let dependency_paths = dependencies
        .files
        .iter()
        .map(|f| f.path.clone())
        .collect::<std::collections::BTreeSet<_>>();
    coverage.dependency_files = dependencies.loaded;
    coverage.skipped.extend(dependencies.skipped);
    manifest.files.extend(dependencies.files);
    coverage.library_overrides = libraries;
    coverage.site_packages = site_packages.ok();
    let mut graph = graph_builder::build_call_graph(
        &parsed.syntax_by_path,
        &semantics,
        &manifest.blocking_database,
        &manifest.escape_hatch_config.executor_wrappers,
    );
    for path in &dependency_paths {
        if let Some(file) = parsed.syntax_by_path.get(path) {
            for f in &file.functions {
                if let Some(id) = graph.node_id(&types::definition_key(path, f)) {
                    graph.dependencies.insert(id);
                }
            }
        }
    }
    if !manifest.config.property_dispatch.is_empty() {
        graph_builder::apply_property_dispatch(
            &mut graph,
            &parsed.syntax_by_path,
            &semantics,
            &manifest.config.property_dispatch,
        )?;
    }
    Ok((
        ProjectGraph {
            manifest,
            syntax_by_path: parsed.syntax_by_path,
            graph,
            warnings,
            coverage,
        },
        extra,
    ))
}

fn with_analysis<T>(
    paths: &[impl AsRef<std::path::Path>],
    options: &AnalysisOptions,
    consume: impl FnOnce(AnalysisRun<'_>) -> Result<T, AnalysisError>,
) -> Result<T, AnalysisError> {
    let (
        ProjectGraph {
            manifest,
            syntax_by_path,
            mut graph,
            warnings,
            coverage,
        },
        filter,
    ) = prepare_project(paths, options, |manifest, parsed, warnings| {
        if options.comparison {
            Ok(policy::Filter::default())
        } else {
            policy::Filter::new(manifest, parsed, options, warnings)
        }
    })?;
    let propagation = propagator::propagate_for_project(
        &mut graph,
        &syntax_by_path,
        &manifest.config.root,
        options.public_api,
    );
    let limited = manifest.files.iter().any(|f| {
        f.is_first_party
            && f.kind == types::FileKind::Source
            && !manifest.selected_paths.contains(&f.path)
    });
    let source_text_by_path = manifest
        .files
        .into_iter()
        .map(|file| (file.path, std::sync::Arc::unwrap_or_clone(file.source)))
        .collect::<BTreeMap<_, _>>();
    consume(AnalysisRun {
        input: ReportInput {
            project_root: &manifest.config.root,
            graph: &graph,
            propagation: &propagation,
            syntax_by_path: &syntax_by_path,
            source_text_by_path: &source_text_by_path,
            blocking_database: &manifest.blocking_database,
            warnings: &warnings,
            severity: manifest.config.severity,
            intervention_strategy: manifest.config.intervention_strategy,
        },
        config: &manifest.config,
        filter,
        coverage,
        limited,
    })
}

fn source_excerpts(
    config: &types::StratoConfig,
    report: &Report,
    source_text_by_path: &BTreeMap<Utf8PathBuf, String>,
) -> BTreeMap<(String, usize), String> {
    let mut excerpts = BTreeMap::new();
    if config.output_format == types::OutputFormat::Text {
        let mut requested = BTreeMap::<&str, std::collections::BTreeSet<usize>>::new();
        for diagnostic in &report.diagnostics {
            let site = &diagnostic.primary_location;
            requested.entry(&site.file).or_default().insert(site.line);
        }
        for (path, source) in source_text_by_path {
            let file = reporter::relative_path(path, &config.root);
            if let Some(lines) = requested.get(file.as_str()) {
                for (index, text) in source.lines().enumerate() {
                    if lines.contains(&(index + 1)) {
                        excerpts.insert((file.clone(), index + 1), text.to_string());
                    }
                }
            }
        }
    }
    excerpts
}

fn derived_warnings(
    syntax_by_path: &BTreeMap<Utf8PathBuf, FileSyntax>,
    semantics: &types::SemanticFacts,
    config: &types::StratoConfig,
) -> Vec<AnalysisWarning> {
    let mut warnings = Vec::new();
    for path in syntax_by_path.keys() {
        if !python_supports_asyncio_to_thread(&config.python_version)
            && semantics
                .calls_by_path
                .get(path)
                .is_some_and(|calls| calls.iter().any(is_asyncio_to_thread_call))
        {
            warnings.push(AnalysisWarning::Configuration {
                path: Some(path.clone()),
                message: format!(
                    "asyncio.to_thread is unavailable for configured python_version {}; executor protection was not applied",
                    config.python_version
                ),
            });
        }
    }
    warnings
}

fn python_supports_asyncio_to_thread(version: &str) -> bool {
    !matches!(version, "3.7" | "3.8")
}

fn is_asyncio_to_thread_call(call: &types::SemanticCall) -> bool {
    match &call.target {
        types::SemanticTarget::ExternalQualifiedNames(names) => {
            names.iter().any(|name| name == "asyncio.to_thread")
        }
        types::SemanticTarget::FirstPartyDefinition(_) | types::SemanticTarget::Unknown => false,
    }
}

fn apply_overrides(
    config: &mut types::StratoConfig,
    options: &AnalysisOptions,
) -> Result<(), AnalysisError> {
    config.fail_on = options.fail_on.unwrap_or(config.fail_on);
    config.fail_on_warning |= options.fail_on_warning;
    config.fail_on_unresolved |= options.fail_on_unresolved;
    config.max_findings = options.max_findings.unwrap_or(config.max_findings);
    if let Some(strategy) = options.intervention_strategy {
        config.intervention_strategy = strategy;
    }
    if let Some(severity) = options.severity {
        config.severity = severity;
    }
    if let Some(output_format) = options.output_format {
        config.output_format = output_format;
    }
    if let Some(cache_enabled) = options.cache_enabled {
        config.cache_enabled = cache_enabled;
    }
    if let Some(python_version) = &options.python_version {
        validate_python_version(python_version)?;
        config.python_version.clone_from(python_version);
    }
    Ok(())
}

fn validate_python_version(version: &str) -> Result<(), discovery::DiscoverError> {
    if matches!(
        version,
        "3.7" | "3.8" | "3.9" | "3.10" | "3.11" | "3.12" | "3.13" | "3.14" | "3.15"
    ) {
        return Ok(());
    }
    Err(discovery::DiscoverError::Config {
        message: "Invalid python_version: must be '3.7'...'3.15'".to_string(),
    })
}
