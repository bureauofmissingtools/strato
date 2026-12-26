//! CLI argument parsing for the `strato` binary.

use std::path::PathBuf;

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
    Check {
        #[command(flatten)]
        project: Project,
        /// Open the interactive review in a foreground terminal, even in an unfamiliar shell.
        #[arg(hide_short_help = true, help_heading = "Display", long, conflicts_with_all = [
            "output", "explain_coverage", "impact", "write_baseline", "all_paths",
            "details", "quiet", "verbose",
        ])]
        tui: bool,
        /// Choose a non-interactive format. Defaults to interactive review in a human terminal.
        #[arg(long, value_enum)]
        output: Option<OutputFormat>,
        /// Show only coverage and environment details (text or JSON). Only coverage gates apply.
        #[arg(hide_short_help = true, help_heading = "Coverage", long, conflicts_with_all = [
            "severity", "write_baseline",
            "all_paths", "details", "quiet", "verbose",
        ])]
        explain_coverage: bool,
        /// Compare all helper fixes separately. Only coverage gates apply (text or JSON).
        #[arg(hide_short_help = true, help_heading = "Migration planning", long, conflicts_with_all = [
            "explain_coverage", "severity", "write_baseline",
            "all_paths", "details", "quiet", "verbose",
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
        /// Show individual async callers for each blocking site.
        #[arg(long)]
        all_paths: bool,
        /// Show every group and warning in text.
        #[arg(long)]
        details: bool,
        /// Show compact locations and call chains, keeping the same shortlist.
        #[arg(hide_short_help = true, help_heading = "Display", short, long)]
        quiet: bool,
        /// Show detailed analysis progress.
        #[arg(hide_short_help = true, help_heading = "Display", short, long, action = ArgAction::Count)]
        verbose: u8,
    },
    /// Measure blocking calls and timer lag in a trusted Python workload.
    Record {
        /// Path for the recording. Replaces the file when a recording is produced.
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
    /// Require both warning-free analysis and resolved calls.
    #[arg(hide_short_help = true, help_heading = "Coverage", long)]
    strict: bool,
    /// Disable caching for this run.
    #[arg(hide_short_help = true, help_heading = "Cache", long)]
    no_cache: bool,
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
            no_cache: self.no_cache,
            public_api: self.public_api,
            no_gitignore: self.no_gitignore,
            baseline: self.baseline,
            strict: self.strict,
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
