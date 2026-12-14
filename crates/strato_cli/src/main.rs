//! Strato command-line entry point.

mod args;
mod output;

use args::{Cli, Command};
use clap::Parser;
use std::io::{self, Write};
use strato_core::types::OutputFormat;
use strato_core::{AnalysisError, AnalysisOptions, ConfigSource, discovery::DiscoverError};

fn main() {
    let cli = Cli::parse();
    let exit_code = run(cli);
    std::process::exit(exit_code);
}

fn run(cli: Cli) -> i32 {
    match cli.command {
        Command::Check {
            paths,
            config,
            output,
            intervention_strategy,
            severity,
            selected_only,
            no_gitignore,
            baseline,
            write_baseline,
            fail_on,
            fail_on_warning,
            fail_on_unresolved,
            strict,
            max_findings,
            cache,
            no_cache,
            clear_cache,
            first_party,
            python_version,
            all_paths,
            quiet,
            verbose,
        } => {
            let options = AnalysisOptions {
                config: config.map_or(ConfigSource::Defaults, ConfigSource::Path),
                intervention_strategy: intervention_strategy.map(Into::into),
                severity: severity.map(Into::into),
                output_format: output.map(Into::into),
                cache_enabled: (cache || no_cache).then_some(cache),
                selected_only,
                no_gitignore,
                baseline,
                write_baseline,
                fail_on: fail_on.map(Into::into),
                fail_on_warning: fail_on_warning || strict,
                fail_on_unresolved: fail_on_unresolved || strict,
                max_findings,
                clear_cache,
                group_by_site: !all_paths,
                first_party_modules: (!first_party.is_empty()).then_some(first_party),
                python_version,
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
                    match render_output(&analysis, quiet) {
                        Ok(()) => analysis.exit_code,
                        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {
                            analysis.exit_code
                        }
                        Err(error) => {
                            eprintln!("failed to render output: {error}");
                            2
                        }
                    }
                }
                Err(error) => handle_error(error),
            }
        }
    }
}

fn render_output(analysis: &strato_core::AnalysisOutput, quiet: bool) -> io::Result<()> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    match analysis.output_format {
        OutputFormat::Text => output::text::render(&mut out, analysis, quiet)?,
        OutputFormat::Json => output::json::render(&mut out, analysis)?,
        OutputFormat::Sarif => output::sarif::render(&mut out, analysis)?,
    }
    out.flush()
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
