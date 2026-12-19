//! Strato command-line entry point.

mod args;
mod output;

use args::{Cli, Command};
use clap::Parser;
use std::io::{self, Write};
use strato_core::types::OutputFormat;
use strato_core::{AnalysisError, AnalysisOptions, discovery::DiscoverError};

fn main() {
    let cli = Cli::parse();
    let exit_code = run(cli);
    std::process::exit(exit_code);
}

fn run(cli: Cli) -> i32 {
    match cli.command {
        Command::Impact {
            project,
            fixes,
            limit,
            output,
        } => {
            let (paths, options) = project.into_analysis();
            match strato_core::analyze_impact(&paths, &options, &fixes) {
                Ok(impact) => write_output(impact.exit_code, |out| {
                    output::impact::render(out, &impact, output, limit.get())
                }),
                Err(error) => handle_error(error),
            }
        }
        Command::Check {
            project,
            output,
            intervention_strategy,
            severity,
            write_baseline,
            fail_on,
            max_findings,
            all_paths,
            quiet,
            verbose,
        } => {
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
            if verbose > 0 && !quiet {
                for path in &paths {
                    eprintln!("Analyzing {}", path.display());
                }
            }
            match strato_core::analyze_paths_with_options(&paths, &options) {
                Ok(analysis) => {
                    if verbose > 0 && !quiet {
                        eprintln!(
                            "{}, {}, {}",
                            output::text::count(analysis.source_files, "source file"),
                            output::text::count(analysis.unresolved_calls, "unresolved call"),
                            output::text::count(analysis.report.warnings.len(), "analysis warning")
                        );
                    }
                    if verbose > 1 && !quiet {
                        eprintln!(
                            "Python {}, roots {:?}",
                            analysis.coverage.python_version, analysis.coverage.source_roots
                        );
                        for (path, reason) in &analysis.coverage.skipped {
                            eprintln!("Skipped {path} ({reason})");
                        }
                    }
                    write_output(analysis.exit_code, |out| match analysis.output_format {
                        OutputFormat::Text => output::text::render(out, &analysis, quiet),
                        OutputFormat::Json => output::json::render(out, &analysis),
                        OutputFormat::Sarif => output::sarif::render(out, &analysis),
                    })
                }
                Err(error) => handle_error(error),
            }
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
