//! CLI argument parsing for the `strato` binary.

use std::{num::NonZeroUsize, path::PathBuf};

use clap::{ArgAction, Args, Parser, Subcommand, ValueEnum};
use strato_core::{AnalysisOptions, ConfigSource};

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
        #[command(flatten)]
        project: Project,
        /// Output format.
        #[arg(long, value_enum)]
        output: Option<OutputFormat>,
        /// Show only coverage and environment details (text or JSON). Only coverage gates apply.
        #[arg(long, conflicts_with_all = [
            "intervention_strategy", "severity", "write_baseline", "fail_on",
            "max_findings", "all_paths", "details", "quiet", "verbose",
        ])]
        explain_coverage: bool,
        /// Compare all helper fixes separately. Only coverage gates apply (text or JSON).
        #[arg(long, conflicts_with_all = [
            "explain_coverage", "intervention_strategy", "severity", "write_baseline",
            "fail_on", "max_findings", "all_paths", "details", "quiet", "verbose",
        ])]
        impact: bool,
        /// With --impact, simulate offloading a helper by definition. Repeat in plan order.
        #[arg(
            long = "fix",
            requires = "impact",
            hide_short_help = true,
            value_name = "FILE:LINE"
        )]
        fixes: Vec<String>,
        /// With --impact, show at most N helpers in text (default 10).
        #[arg(long, requires = "impact", hide_short_help = true, value_name = "N")]
        limit: Option<NonZeroUsize>,
        /// Override intervention point strategy.
        #[arg(long, value_enum)]
        intervention_strategy: Option<InterventionStrategy>,
        /// Override diagnostic severity.
        #[arg(long, value_enum)]
        severity: Option<Severity>,
        /// Record current interventions and allow existing findings.
        #[arg(long, value_name = "PATH", conflicts_with = "baseline")]
        write_baseline: Option<PathBuf>,
        /// Count findings of at least this severity toward failure (default error).
        #[arg(long, value_enum)]
        fail_on: Option<Severity>,
        /// Allow up to this many ungrouped findings of qualifying severity.
        #[arg(long)]
        max_findings: Option<usize>,
        /// Show individual async interventions even when several share the same blocking site.
        #[arg(long)]
        all_paths: bool,
        /// Print every grouped diagnostic and warning instead of the top fixes.
        #[arg(long)]
        details: bool,
        /// Suppress non-diagnostic output.
        #[arg(short, long)]
        quiet: bool,
        /// Show detailed analysis progress.
        #[arg(short, long, action = ArgAction::Count)]
        verbose: u8,
    },
    /// Compatibility spelling for check --impact.
    #[command(hide = true)]
    Impact {
        #[command(flatten)]
        project: Project,
        /// Simulate offloading a helper at its project-relative definition. Include the column if shown. Repeat in plan order.
        #[arg(long = "fix", value_name = "FILE:LINE")]
        fixes: Vec<String>,
        /// Maximum helpers in the text ranking. JSON and the cumulative plan always include all rows.
        #[arg(long, default_value = "10", value_name = "N")]
        limit: NonZeroUsize,
        /// Impact report format, independent of the configured check format.
        #[arg(long, value_enum, default_value = "text")]
        output: ImpactFormat,
    },
    /// Look for loops that may starve other asyncio tasks (experimental).
    Starvation {
        #[command(flatten)]
        project: Project,
        /// Report and apply finding policy only to high-priority loops.
        #[arg(long)]
        high_only: bool,
        /// Loop report format.
        #[arg(long, value_enum, default_value = "text")]
        output: ImpactFormat,
    },
    /// Simulate slow filesystem calls on the asyncio loop in a trusted Python workload.
    Stress {
        /// Milliseconds added per supported call, e.g. 5 or 5ms (maximum 1000).
        #[arg(long, value_parser = milliseconds, value_name = "MS")]
        filesystem_delay: f64,
        /// Maximum lag in ms. In paired mode, fail on a new budget crossing.
        #[arg(long, value_parser = milliseconds, value_name = "MS")]
        max_lag_ms: Option<f64>,
        /// Run the trusted command three times (warm-up, control, injected).
        #[arg(long)]
        paired: bool,
        /// Path for the recording. Replaces the file on success.
        #[arg(long, default_value = "strato-stress.json")]
        output: PathBuf,
        /// Limit injection to supported calls in files under this directory.
        #[arg(long, default_value = ".")]
        root: PathBuf,
        /// Python command and arguments after -- (e.g. -- python -m pytest).
        #[arg(last = true, required = true, num_args = 1..)]
        command: Vec<std::ffi::OsString>,
    },
    /// Run a trusted Python workload with opt-in local asyncio instrumentation.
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
    Report {
        /// A local recording made with strato record or strato stress.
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
        output: ImpactFormat,
    },
    /// Compatibility spelling for check --explain-coverage.
    #[command(hide = true)]
    Doctor {
        #[command(flatten)]
        project: Project,
        /// Diagnostic report format.
        #[arg(long, value_enum, default_value = "text")]
        output: ImpactFormat,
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

fn milliseconds(value: &str) -> Result<f64, String> {
    value
        .strip_suffix("ms")
        .unwrap_or(value)
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.0)
        .ok_or_else(|| "expected a positive, finite duration in milliseconds".into())
}

/// Project scope, cache settings and coverage policy shared by analysis commands.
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
    #[arg(long)]
    public_api: bool,
    /// Analyze only the supplied files, without surrounding project sources.
    #[arg(long)]
    selected_only: bool,
    /// Include Git-ignored Python files.
    #[arg(long)]
    no_gitignore: bool,
    /// Report only interventions absent from this Strato baseline (unavailable for starvation).
    #[arg(long, value_name = "PATH")]
    baseline: Option<PathBuf>,
    /// Fail on analysis warnings, including missing imports.
    #[arg(long)]
    fail_on_warning: bool,
    /// Fail on calls without a proven target.
    #[arg(long)]
    fail_on_unresolved: bool,
    /// Require both warning-free analysis and resolved calls.
    #[arg(long)]
    strict: bool,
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
    /// Read installed versions from this metadata directory instead of auto-discovery (repeatable).
    #[arg(long, value_name = "DIR")]
    site_packages: Vec<PathBuf>,
    /// Override Python version.
    #[arg(long, value_name = "VER")]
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
pub(crate) enum ImpactFormat {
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
