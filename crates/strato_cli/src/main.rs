//! Strato command-line entry point.

mod args;
mod output;

use args::{Cli, Command};
use clap::Parser;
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
            no_cache,
            clear_cache,
            first_party,
            python_version,
            quiet,
            verbose,
        } => {
            let options = AnalysisOptions {
                config: config.map_or(ConfigSource::Defaults, ConfigSource::Path),
                intervention_strategy: intervention_strategy.map(Into::into),
                severity: severity.map(Into::into),
                output_format: output.map(Into::into),
                cache_enabled: no_cache.then_some(false),
                clear_cache,
                first_party_modules: (!first_party.is_empty()).then_some(first_party),
                python_version,
            };
            if verbose > 0 && !quiet {
                for path in &paths {
                    eprintln!("Analyzing {}", path.display());
                }
            }
            match strato_core::analyze_paths_with_options(&paths, &options) {
                Ok(analysis)
                    if quiet
                        && analysis.output_format == OutputFormat::Text
                        && analysis.exit_code == 0
                        && analysis.json["warnings"]
                            .as_array()
                            .is_some_and(Vec::is_empty) =>
                {
                    0
                }
                Ok(analysis) => match render_output(analysis.output_format, &analysis.json) {
                    Ok(rendered) => {
                        print!("{rendered}");
                        analysis.exit_code
                    }
                    Err(error) => {
                        eprintln!("failed to render output: {error}");
                        2
                    }
                },
                Err(error) => handle_error(error),
            }
        }
    }
}

fn render_output(
    output: OutputFormat,
    report: &serde_json::Value,
) -> Result<String, serde_json::Error> {
    match output {
        OutputFormat::Text => Ok(output::text::render(report)),
        OutputFormat::Json => output::json::render(report),
        OutputFormat::Sarif => output::sarif::render(report),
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
