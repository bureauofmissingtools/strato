//! Strato command-line entry point.

mod agents;
mod args;
mod coverage;
mod diff;
mod interactive;
mod output;
mod runtime;
#[cfg(target_os = "linux")]
mod session;
mod tui;

use args::{Cli, Command};
use clap::Parser;
use std::io::{self, Write};
use strato_core::{AnalysisError, AnalysisOptions, discovery::DiscoverError};
use strato_core::{impact::Projections, types::OutputFormat};

// The Linux CLI frees millions of short-lived ty allocations across threads.
// Embedders of strato_core retain their own choice of allocator.
#[cfg(target_os = "linux")]
#[global_allocator]
static ALLOCATOR: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

fn main() {
    let cli = Cli::parse();
    let exit_code = run(cli);
    std::process::exit(exit_code);
}

fn run(cli: Cli) -> i32 {
    match cli.command {
        Command::Record {
            output,
            root,
            threshold_ms,
            command,
        } => runtime::record(output, root, threshold_ms, command),
        Command::Diff {
            revision,
            staged,
            output,
            fail_on_coverage_loss,
        } => diff::run(revision.as_deref(), staged, output, fail_on_coverage_loss),
        Command::Check {
            project,
            tui,
            output,
            explain_coverage,
            impact,
            fixes,
            severity,
            write_baseline,
            all_paths,
            details,
            quiet,
            verbose,
        } => {
            if explain_coverage || impact {
                return run_report(project, output, explain_coverage, &fixes);
            }
            let (paths, common) = project.into_analysis();
            let options = AnalysisOptions {
                severity: severity.map(Into::into),
                output_format: output.map(Into::into),
                write_baseline,
                group_by_site: !all_paths,
                ..common
            };
            let details = details || all_paths;
            let view = if !quiet
                && verbose == 0
                && !details
                && output.is_none()
                && options.write_baseline.is_none()
                && wants_review(tui)
            {
                View::Review
            } else {
                View::Report { quiet, details }
            };
            run_check(&paths, &options, verbose, view)
        }
    }
}

fn wants_review(force: bool) -> bool {
    #[cfg(target_os = "linux")]
    if let Some(review) = session::worker_view() {
        return review;
    }
    if force {
        interactive::terminal()
    } else {
        interactive::available()
    }
}

#[derive(Clone, Copy)]
enum View {
    Report { quiet: bool, details: bool },
    Review,
}

impl View {
    fn review(self) -> bool {
        matches!(self, Self::Review)
    }

    // A worker never opens the terminal. It returns the same presentation data
    // the foreground process would have built, over the private session socket.
    fn analyze(
        self,
        session: Option<&mut strato_core::AnalysisSession>,
        manifest: strato_core::types::FileManifest,
        paths: &[std::path::PathBuf],
        options: &AnalysisOptions,
    ) -> Result<(strato_core::AnalysisOutput, Projections), AnalysisError> {
        let mut expanded;
        let options = if self.review() && manifest.config.output_format == OutputFormat::Text {
            expanded = options.clone();
            expanded.group_by_site = false;
            &expanded
        } else {
            options
        };
        strato_core::impact::check_discovered(session, manifest, paths, options, |diagnostics| {
            if matches!(self, Self::Report { details: true, .. }) {
                std::collections::BTreeSet::new()
            } else {
                output::text::candidates(diagnostics)
            }
        })
    }

    fn render(
        self,
        out: &mut impl Write,
        analysis: &strato_core::AnalysisOutput,
        projections: &Projections,
    ) -> io::Result<()> {
        let (quiet, details) = match self {
            Self::Report { quiet, details } => (quiet, details),
            Self::Review if analysis.output_format == OutputFormat::Text => {
                let mut text = Vec::new();
                output::text::render(&mut text, analysis, false, false, projections)?;
                return out.write_all(
                    output::review::scrollback(&String::from_utf8_lossy(&text)).as_bytes(),
                );
            }
            Self::Review => (false, false),
        };
        render(out, analysis, quiet, details, projections)
    }

    fn present(self, analysis: &strato_core::AnalysisOutput, projections: &Projections) -> i32 {
        if self.review() && analysis.output_format == OutputFormat::Text {
            tui::run(&output::review::Review::new(analysis, projections));
        }
        write_output(analysis.exit_code, |out| {
            self.render(out, analysis, projections)
        })
    }
}

fn run_check(
    paths: &[std::path::PathBuf],
    options: &AnalysisOptions,
    verbose: u8,
    view: View,
) -> i32 {
    let progress = verbose > 0 && !matches!(view, View::Report { quiet: true, .. });
    if progress {
        for path in paths {
            eprintln!("Analyzing {}", path.display());
        }
    }
    #[cfg(target_os = "linux")]
    if !options.no_cache
        && options.write_baseline.is_none()
        && verbose == 0
        && let Some(status) = session::check(paths, options, view)
    {
        return status;
    }
    let result = strato_core::discovery::discover_paths(paths, options)
        .map_err(AnalysisError::from)
        .and_then(|manifest| view.analyze(None, manifest, paths, options));
    match result {
        Ok((analysis, projections)) => {
            if progress {
                print_progress(&analysis, verbose);
            }
            view.present(&analysis, &projections)
        }
        Err(error) => handle_error(error),
    }
}

fn render(
    out: &mut impl Write,
    analysis: &strato_core::AnalysisOutput,
    quiet: bool,
    details: bool,
    projections: &Projections,
) -> io::Result<()> {
    match analysis.output_format {
        OutputFormat::Text => output::text::render(out, analysis, quiet, details, projections),
        OutputFormat::Json => output::json::render(out, analysis),
        OutputFormat::Sarif => output::sarif::render(out, analysis),
    }
}

fn run_report(
    project: args::Project,
    output: Option<args::OutputFormat>,
    explain_coverage: bool,
    fixes: &[String],
) -> i32 {
    let format = match output {
        None | Some(args::OutputFormat::Text) => args::ReportFormat::Text,
        Some(args::OutputFormat::Json) => args::ReportFormat::Json,
        Some(args::OutputFormat::Sarif) => {
            eprintln!("--explain-coverage and --impact support --output text or json");
            return 2;
        }
    };
    if explain_coverage {
        return coverage::run(project, format);
    }
    let (paths, options) = project.into_analysis();
    match strato_core::analyze_impact(&paths, &options, fixes) {
        Ok(impact) => write_output(impact.exit_code, |out| {
            output::impact::render(out, &impact, format)
        }),
        Err(error) => handle_error(error),
    }
}

fn print_progress(analysis: &strato_core::AnalysisOutput, verbose: u8) {
    if verbose > 0 {
        eprintln!(
            "{}, {}, {}",
            output::text::count(analysis.source_files, "source file"),
            output::text::count(analysis.unresolved_calls, "unresolved call"),
            output::text::count(analysis.report.warnings.len(), "analysis warning")
        );
    }
    if verbose > 1 {
        eprintln!(
            "Python {}, roots {:?}",
            analysis.coverage.python_version, analysis.coverage.source_roots
        );
        for (path, reason) in &analysis.coverage.skipped {
            eprintln!("Skipped {path} ({reason})");
        }
    }
}

fn write_output(
    exit_code: i32,
    render: impl FnOnce(&mut io::BufWriter<io::StdoutLock<'_>>) -> io::Result<()>,
) -> i32 {
    let mut out = io::BufWriter::new(io::stdout().lock());
    match render(&mut out).and_then(|()| out.flush()) {
        Ok(()) => exit_code,
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => exit_code,
        Err(error) => {
            eprintln!("failed to render output: {error}");
            2
        }
    }
}

fn handle_error(error: AnalysisError) -> i32 {
    match error {
        AnalysisError::Discovery(DiscoverError::Config { message }) => {
            eprintln!("{message}");
            2
        }
        AnalysisError::Discovery(DiscoverError::NoAnalyzableSourceFiles) => {
            eprintln!("No analyzable source files");
            3
        }
        other => {
            eprintln!("{other}");
            2
        }
    }
}
