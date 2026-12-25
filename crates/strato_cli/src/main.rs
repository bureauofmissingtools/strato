//! Strato command-line entry point.

mod args;
mod coverage;
mod diff;
mod output;
mod runtime;
#[cfg(target_os = "linux")]
mod session;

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
            run_check(&paths, &options, quiet, verbose, details || all_paths)
        }
    }
}

fn run_check(
    paths: &[std::path::PathBuf],
    options: &AnalysisOptions,
    quiet: bool,
    verbose: u8,
    details: bool,
) -> i32 {
    if verbose > 0 && !quiet {
        for path in paths {
            eprintln!("Analyzing {}", path.display());
        }
    }
    #[cfg(target_os = "linux")]
    if !options.no_cache
        && options.write_baseline.is_none()
        && verbose == 0
        && let Some(status) = session::check(paths, options, quiet, details)
    {
        return status;
    }
    let result = if details {
        strato_core::analyze_paths_with_options(paths, options)
            .map(|check| (check, Projections::new()))
    } else {
        strato_core::impact::check_with_impact(paths, options, output::text::candidates)
    };
    match result {
        Ok((analysis, projections)) => {
            if !quiet {
                print_progress(&analysis, verbose);
            }
            write_output(analysis.exit_code, |out| {
                render(out, &analysis, quiet, details, &projections)
            })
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
