//! Strato command-line entry point.

mod args;
mod coverage;
mod diff;
mod output;
mod runtime;
mod starvation;

use args::{Cli, Command};
use clap::Parser;
use std::io::{self, Write};
use strato_core::{AnalysisError, AnalysisOptions, discovery::DiscoverError};
use strato_core::{impact::Projections, types::OutputFormat};

fn main() {
    let cli = Cli::parse();
    let exit_code = run(cli);
    std::process::exit(exit_code);
}

fn run(cli: Cli) -> i32 {
    match cli.command {
        Command::Starvation {
            project,
            output,
            high_only,
        } => starvation::run(project, output, high_only),
        Command::Stress {
            output,
            root,
            filesystem_delay,
            max_lag_ms,
            paired,
            command,
        } => runtime::stress(output, root, filesystem_delay, max_lag_ms, paired, command),
        Command::Record {
            output,
            root,
            threshold_ms,
            command,
        } => runtime::record(output, root, threshold_ms, command),
        Command::Report {
            file,
            check,
            output,
            fail_on_unmatched,
        } => runtime::report(file, check, output, fail_on_unmatched),
        Command::Doctor { project, output } => coverage::run(project, output),
        Command::Diff {
            base,
            head,
            output,
            fail_on_coverage_loss,
            only_new,
        } => diff::run(&base, &head, output, fail_on_coverage_loss, only_new),
        Command::Overrides {
            distribution,
            profile,
            version,
            python_version,
        } => inspect_catalog(
            distribution.as_deref(),
            version.as_deref(),
            &python_version,
            profile.as_deref(),
        ),
        Command::Impact {
            project,
            fixes,
            limit,
            output,
        } => run_impact(project, &fixes, limit.get(), output),
        Command::Check {
            project,
            output,
            explain_coverage,
            impact,
            fixes,
            limit,
            intervention_strategy,
            severity,
            write_baseline,
            fail_on,
            max_findings,
            all_paths,
            details,
            quiet,
            verbose,
        } => {
            if explain_coverage || impact {
                return run_report(project, output, explain_coverage, &fixes, limit);
            }
            let (paths, common) = project.into_analysis();
            let options = AnalysisOptions {
                intervention_strategy: intervention_strategy.map(Into::into),
                severity: severity.map(Into::into),
                output_format: output.map(Into::into),
                write_baseline,
                fail_on: fail_on.map(Into::into),
                max_findings,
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
    let result = if quiet || details {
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
            write_output(analysis.exit_code, |out| match analysis.output_format {
                OutputFormat::Text => {
                    output::text::render(out, &analysis, quiet, details, &projections)
                }
                OutputFormat::Json => output::json::render(out, &analysis),
                OutputFormat::Sarif => output::sarif::render(out, &analysis),
            })
        }
        Err(error) => handle_error(error),
    }
}

fn run_report(
    project: args::Project,
    output: Option<args::OutputFormat>,
    explain_coverage: bool,
    fixes: &[String],
    limit: Option<std::num::NonZeroUsize>,
) -> i32 {
    let format = match output {
        None | Some(args::OutputFormat::Text) => args::ImpactFormat::Text,
        Some(args::OutputFormat::Json) => args::ImpactFormat::Json,
        Some(args::OutputFormat::Sarif) => {
            eprintln!("--explain-coverage and --impact support --output text or json");
            return 2;
        }
    };
    if explain_coverage {
        coverage::run(project, format)
    } else {
        run_impact(
            project,
            fixes,
            limit.map_or(10, std::num::NonZeroUsize::get),
            format,
        )
    }
}

fn run_impact(
    project: args::Project,
    fixes: &[String],
    limit: usize,
    output: args::ImpactFormat,
) -> i32 {
    let (paths, options) = project.into_analysis();
    match strato_core::analyze_impact(&paths, &options, fixes) {
        Ok(impact) => write_output(impact.exit_code, |out| {
            output::impact::render(out, &impact, output, limit)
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

fn inspect_catalog(
    distribution: Option<&str>,
    version: Option<&str>,
    python: &str,
    profile: Option<&str>,
) -> i32 {
    let catalog = match strato_core::overrides::inspect(distribution, version, python) {
        Ok(catalog) => catalog,
        Err(error) => return handle_error(error.into()),
    };
    if let Some(name) = profile {
        let Some(snippet) = catalog["release"]["profiles"][name].as_str() else {
            eprintln!("No reviewed profile '{name}' for this distribution, version and target");
            return 2;
        };
        return write_output(0, |out| writeln!(out, "{}", snippet.trim_end()));
    }
    write_output(0, |out| {
        serde_json::to_writer_pretty(&mut *out, &catalog)?;
        writeln!(out)
    })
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
