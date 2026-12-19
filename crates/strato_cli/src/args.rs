//! CLI argument parsing for the `strato` binary.

use std::path::PathBuf;

use clap::{ArgAction, Parser, Subcommand, ValueEnum};

/// Parsed command-line arguments.
#[derive(Debug, Parser)]
#[command(
    name = "strato",
    version,
    about = "Detect blocking calls in Python async contexts"
)]
pub(crate) struct Cli {
    /// Command to execute.
    #[command(subcommand)]
    pub(crate) command: Command,
}

/// Supported top-level commands.
#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Analyze Python files under a path.
    Check {
        /// Files or directories to analyze.
        #[arg(value_name = "PATHS", default_value = ".")]
        paths: Vec<PathBuf>,
        /// Path to pyproject.toml.
        #[arg(long, value_name = "PATH")]
        config: Option<PathBuf>,
        /// Output format.
        #[arg(long, value_enum)]
        output: Option<OutputFormat>,
        /// Override intervention point strategy.
        #[arg(long, value_enum)]
        intervention_strategy: Option<InterventionStrategy>,
        /// Override diagnostic severity.
        #[arg(long, value_enum)]
        severity: Option<Severity>,
        /// Analyze only the supplied files, without surrounding project sources.
        #[arg(long)]
        selected_only: bool,
        /// Include Git-ignored Python files.
        #[arg(long)]
        no_gitignore: bool,
        /// Report only interventions absent from this Strato baseline.
        #[arg(long, value_name = "PATH", conflicts_with = "write_baseline")]
        baseline: Option<PathBuf>,
        /// Record current interventions and allow existing findings.
        #[arg(long, value_name = "PATH")]
        write_baseline: Option<PathBuf>,
        /// Count findings of at least this severity toward failure (default error).
        #[arg(long, value_enum)]
        fail_on: Option<Severity>,
        /// Fail on analysis warnings, including missing imports.
        #[arg(long)]
        fail_on_warning: bool,
        /// Fail on calls without a proven target.
        #[arg(long)]
        fail_on_unresolved: bool,
        /// Require both warning-free analysis and resolved calls.
        #[arg(long)]
        strict: bool,
        /// Allow up to this many ungrouped findings of qualifying severity.
        #[arg(long)]
        max_findings: Option<usize>,
        /// Enable the opt-in source-bearing syntax cache.
        #[arg(long, conflicts_with = "no_cache")]
        cache: bool,
        /// Disable caching for this run.
        #[arg(long)]
        no_cache: bool,
        /// Clear the cache before analysis.
        #[arg(long)]
        clear_cache: bool,
        /// Limit first-party source analysis to these dotted module prefixes.
        #[arg(long, value_name = "MODULES", value_delimiter = ',')]
        first_party: Vec<String>,
        /// Override Python version.
        #[arg(long, value_name = "VER")]
        python_version: Option<String>,
        /// Show individual async interventions even when several share the same blocking site.
        #[arg(long)]
        all_paths: bool,
        /// Suppress non-diagnostic output.
        #[arg(short, long)]
        quiet: bool,
        /// Show detailed analysis progress.
        #[arg(short, long, action = ArgAction::Count)]
        verbose: u8,
    },
}

/// Supported diagnostic output formats.
#[derive(Copy, Clone, Debug, ValueEnum)]
pub(crate) enum OutputFormat {
    /// Human-readable text output.
    Text,
    /// Machine-readable JSON output.
    Json,
    /// SARIF output for code scanning integrations.
    Sarif,
}

/// Supported intervention point strategies.
#[derive(Copy, Clone, Debug, ValueEnum)]
pub(crate) enum InterventionStrategy {
    /// Report deepest first-party call site.
    FirstPartyDeepest,
    /// Report the async-to-sync boundary.
    AsyncBoundary,
}

impl From<InterventionStrategy> for strato_core::types::InterventionStrategy {
    fn from(value: InterventionStrategy) -> Self {
        match value {
            InterventionStrategy::FirstPartyDeepest => Self::FirstPartyDeepest,
            InterventionStrategy::AsyncBoundary => Self::AsyncBoundary,
        }
    }
}

/// Supported diagnostic severities.
#[derive(Copy, Clone, Debug, ValueEnum)]
pub(crate) enum Severity {
    /// Emit diagnostics as errors.
    Error,
    /// Emit diagnostics as warnings.
    Warning,
}

impl From<Severity> for strato_core::types::DiagnosticSeverity {
    fn from(value: Severity) -> Self {
        match value {
            Severity::Error => Self::Error,
            Severity::Warning => Self::Warning,
        }
    }
}

impl From<OutputFormat> for strato_core::types::OutputFormat {
    fn from(value: OutputFormat) -> Self {
        match value {
            OutputFormat::Text => Self::Text,
            OutputFormat::Json => Self::Json,
            OutputFormat::Sarif => Self::Sarif,
        }
    }
}
