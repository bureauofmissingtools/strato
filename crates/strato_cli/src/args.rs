//! CLI argument parsing for the `strato` binary.

use std::{num::NonZeroUsize, path::PathBuf};

use clap::{ArgAction, Args, Parser, Subcommand, ValueEnum};
use strato_core::{AnalysisOptions, ConfigSource};

/// Parsed command-line arguments.
#[derive(Debug, Parser)]
#[command(
    name = "strato",
    version,
    about = "Detect blocking calls in Python async contexts",
    after_help = "Use strato <COMMAND> --help for advanced options."
)]
pub(crate) struct Cli {
    /// Command to execute.
    #[command(subcommand)]
    pub(crate) command: Command,
}

/// Supported top-level commands.
#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Find blocking calls in async Python.
    #[command(
        after_long_help = "Use strato overrides --help to inspect the library rules used by check."
    )]
    Check {
        #[command(flatten)]
        project: Project,
        /// Output format.
        #[arg(long, value_enum)]
        output: Option<OutputFormat>,
        /// Show only coverage and environment details (text or JSON). Only coverage gates apply.
        #[arg(hide_short_help = true, help_heading = "Coverage", long, conflicts_with_all = [
            "intervention_strategy", "severity", "write_baseline", "fail_on",
            "max_findings", "all_paths", "details", "quiet", "verbose",
        ])]
        explain_coverage: bool,
        /// Compare all helper fixes separately. Only coverage gates apply (text or JSON).
        #[arg(hide_short_help = true, help_heading = "Migration planning", long, conflicts_with_all = [
            "explain_coverage", "intervention_strategy", "severity", "write_baseline",
            "fail_on", "max_findings", "all_paths", "details", "quiet", "verbose",
        ])]
        impact: bool,
        /// With --impact, simulate offloading a helper by definition. Repeat in plan order.
        #[arg(
            hide_short_help = true,
            help_heading = "Migration planning",
            long = "fix",
            requires = "impact",
            value_name = "FILE:LINE"
        )]
        fixes: Vec<String>,
        /// With --impact, show at most N helpers in text (default 10).
        #[arg(
            hide_short_help = true,
            help_heading = "Migration planning",
            long,
            requires = "impact",
            value_name = "N"
        )]
        limit: Option<NonZeroUsize>,
        /// Override intervention point strategy.
        #[arg(
            hide_short_help = true,
            help_heading = "Finding policy",
            long,
            value_enum
        )]
        intervention_strategy: Option<InterventionStrategy>,
        /// Set finding severity. Warnings are advisory by default.
        #[arg(long, value_enum)]
        severity: Option<Severity>,
        /// Record current interventions and allow existing findings.
        #[arg(
            hide_short_help = true,
            help_heading = "Finding policy",
            long,
            value_name = "PATH",
            conflicts_with = "baseline"
        )]
        write_baseline: Option<PathBuf>,
        /// Count findings of at least this severity toward failure (default error).
        #[arg(
            hide_short_help = true,
            help_heading = "Finding policy",
            long,
            value_enum
        )]
        fail_on: Option<Severity>,
        /// Allow up to this many ungrouped findings of qualifying severity.
        #[arg(hide_short_help = true, help_heading = "Finding policy", long)]
        max_findings: Option<usize>,
        /// Show individual async callers for each blocking site.
        #[arg(long)]
        all_paths: bool,
        /// Show every group and warning in text.
        #[arg(long)]
        details: bool,
        /// Suppress non-diagnostic output.
        #[arg(hide_short_help = true, help_heading = "Display", short, long)]
        quiet: bool,
        /// Show detailed analysis progress.
        #[arg(hide_short_help = true, help_heading = "Display", short, long, action = ArgAction::Count)]
        verbose: u8,
    },
    /// Measure blocking calls and timer lag in a trusted Python workload.
    #[command(
        after_help = "Use strato report --help to review saved timings or compare them with static findings."
    )]
    Record {
        /// Path for the recording. Replaces the file on success.
        #[arg(long, default_value = "strato-runtime.json")]
        output: PathBuf,
        /// Project directory used for recording relative paths.
        #[arg(long, default_value = ".")]
        root: PathBuf,
        /// Threshold in milliseconds for slow operations and lag.
        #[arg(long, default_value = "10")]
        threshold_ms: f64,
        /// Python command and arguments after -- (e.g. -- python -m myapp).
        #[arg(last = true, required = true, num_args = 1..)]
        command: Vec<std::ffi::OsString>,
    },
    /// Review an asyncio recording and optionally join it with static findings.
    #[command(hide = true)]
    Report {
        /// A local recording made with strato record.
        #[arg(default_value = "strato-runtime.json")]
        file: PathBuf,
        /// JSON from strato check . --all-paths --output json.
        #[arg(long)]
        check: Option<PathBuf>,
        /// Exit 1 for observed calls in analyzed files with no matching static site.
        #[arg(long, requires = "check")]
        fail_on_unmatched: bool,
        /// Observation report format.
        #[arg(long, value_enum, default_value = "text")]
        output: ReportFormat,
    },
    /// Find new blocking paths in Git changes, ignoring existing debt.
    #[command(
        after_help = "Examples:\n  strato diff                  All local edits since HEAD\n  strato diff --staged         Only staged edits\n  strato diff origin/main      Branch changes plus local edits\n  strato diff origin/main...HEAD  Committed branch changes only"
    )]
    Diff {
        /// Compare edits since HEAD, since a branch's merge base, or between commits.
        #[arg(value_name = "BASE|BASE...HEAD", conflicts_with = "staged")]
        revision: Option<String>,
        /// Compare HEAD to the index only.
        #[arg(long)]
        staged: bool,
        /// Also fail if analysis loses coverage.
        #[arg(long)]
        fail_on_coverage_loss: bool,
        /// Comparison format.
        #[arg(long, value_enum, default_value = "text")]
        output: DiffFormat,
    },
    /// Print the bundled library catalog or check an installed version (JSON).
    #[command(hide = true)]
    Overrides {
        /// Python distribution name.
        distribution: Option<String>,
        /// Exact installed version.
        version: Option<String>,
        /// Print a conditional TOML recipe for an exact version instead of JSON.
        #[arg(long, requires = "version")]
        profile: Option<String>,
        /// Python target for checking a version.
        #[arg(long, default_value = "3.9")]
        python_version: String,
    },
}

/// Project scope, cache settings and coverage policy for check and its reports.
#[derive(Debug, Args)]
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct Project {
    /// Files or directories to analyze.
    #[arg(value_name = "PATHS", default_value = ".")]
    paths: Vec<PathBuf>,
    /// Path to pyproject.toml.
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
    /// Analyze public async APIs as entry points even when called from other application code.
    #[arg(hide_short_help = true, help_heading = "Project scope", long)]
    public_api: bool,
    /// Analyze only the supplied files, without surrounding project sources.
    #[arg(hide_short_help = true, help_heading = "Project scope", long)]
    selected_only: bool,
    /// Include Git-ignored Python files.
    #[arg(hide_short_help = true, help_heading = "Project scope", long)]
    no_gitignore: bool,
    /// Report only interventions absent from this Strato baseline.
    #[arg(
        hide_short_help = true,
        help_heading = "Finding policy",
        long,
        value_name = "PATH"
    )]
    baseline: Option<PathBuf>,
    /// Fail on analysis warnings, including missing imports.
    #[arg(hide_short_help = true, help_heading = "Coverage", long)]
    fail_on_warning: bool,
    /// Fail on calls without a proven target.
    #[arg(hide_short_help = true, help_heading = "Coverage", long)]
    fail_on_unresolved: bool,
    /// Require both warning-free analysis and resolved calls.
    #[arg(hide_short_help = true, help_heading = "Coverage", long)]
    strict: bool,
    /// Enable the opt-in source-bearing syntax cache.
    #[arg(
        hide_short_help = true,
        help_heading = "Cache",
        long,
        conflicts_with = "no_cache"
    )]
    cache: bool,
    /// Disable caching for this run.
    #[arg(hide_short_help = true, help_heading = "Cache", long)]
    no_cache: bool,
    /// Clear the cache before analysis.
    #[arg(hide_short_help = true, help_heading = "Cache", long)]
    clear_cache: bool,
    /// Limit first-party source analysis to these dotted module prefixes.
    #[arg(
        hide_short_help = true,
        help_heading = "Project scope",
        long,
        value_name = "MODULES",
        value_delimiter = ','
    )]
    first_party: Vec<String>,
    /// Read installed versions from this metadata directory instead of auto-discovery (repeatable).
    #[arg(
        hide_short_help = true,
        help_heading = "Project scope",
        long,
        value_name = "DIR"
    )]
    site_packages: Vec<PathBuf>,
    /// Override Python version.
    #[arg(
        hide_short_help = true,
        help_heading = "Project scope",
        long,
        value_name = "VER"
    )]
    python_version: Option<String>,
}

impl Project {
    pub(crate) fn into_analysis(self) -> (Vec<PathBuf>, AnalysisOptions) {
        let options = AnalysisOptions {
            config: self
                .config
                .map_or(ConfigSource::Defaults, ConfigSource::Path),
            cache_enabled: (self.cache || self.no_cache).then_some(self.cache),
            selected_only: self.selected_only,
            public_api: self.public_api,
            no_gitignore: self.no_gitignore,
            baseline: self.baseline,
            fail_on_warning: self.fail_on_warning || self.strict,
            fail_on_unresolved: self.fail_on_unresolved || self.strict,
            clear_cache: self.clear_cache,
            first_party_modules: (!self.first_party.is_empty()).then_some(self.first_party),
            site_packages: self.site_packages,
            python_version: self.python_version,
            ..AnalysisOptions::defaults()
        };
        (self.paths, options)
    }
}

#[derive(Copy, Clone, Debug, ValueEnum)]
pub(crate) enum ReportFormat {
    Text,
    Json,
}

#[derive(Copy, Clone, Debug, ValueEnum)]
pub(crate) enum DiffFormat {
    Text,
    Json,
    Github,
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
