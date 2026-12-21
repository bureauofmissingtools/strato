//! Explain the project, dependency metadata and coverage of an ordinary check.

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::PathBuf;

use serde::Serialize;
use strato_core::{
    AnalysisOptions, AnalysisOutput, ConfigSource, STRATO_VERSION, ScanMetadata,
    coverage::Coverage,
    overrides::{self, CatalogSummary, Status},
    reporter::ReportWarning,
    types::StratoConfig,
};

use crate::{
    args::{ImpactFormat, OutputFormat, Project},
    output::text::count,
};

pub(crate) fn explain(project: Project, output: Option<OutputFormat>) -> i32 {
    match output {
        None | Some(OutputFormat::Text) => run(project, ImpactFormat::Text),
        Some(OutputFormat::Json) => run(project, ImpactFormat::Json),
        Some(OutputFormat::Sarif) => {
            eprintln!("--explain-coverage supports --output text or json");
            2
        }
    }
}

pub(crate) fn run(project: Project, output: ImpactFormat) -> i32 {
    let (paths, mut options) = project.into_analysis();
    // The coverage inventory needs no source excerpts.
    options.output_format = Some(strato_core::types::OutputFormat::Json);
    let (config, analysis) = match strato_core::diagnose_paths(&paths, &options) {
        Ok(result) => result,
        Err(error) => return crate::handle_error(error),
    };
    let report = Report::new(&options, &config, &analysis);
    crate::write_output(report.exit_code, |out| match output {
        ImpactFormat::Text => report.render(out),
        ImpactFormat::Json => {
            serde_json::to_writer_pretty(&mut *out, &report)?;
            writeln!(out)
        }
    })
}

fn gap_advice(coverage: &Coverage, include_calls: bool) -> Vec<&'static str> {
    let mut advice = Vec::new();
    if !coverage.failed_files.is_empty() {
        advice
            .push("Review the failed files and check that --python-version matches your project.");
    }
    if !coverage.omitted_local_files.is_empty() {
        advice.push("Include the omitted local definitions. Check --selected-only, --first-party, src_roots, exclude and .gitignore.");
    }
    if !coverage.unresolved_imports.is_empty() {
        advice.push("Activate the project environment and install missing dependencies. For local imports, check src_roots and stub_paths in [tool.strato].");
    }
    if include_calls {
        advice.push("Check type annotations and stubs at unresolved calls. Strato skips calls without a proven target.");
    }
    advice
}

/// Dynamic calls are common. Keep small counts in the summary unless they failed a gate.
pub(crate) fn render_advice(out: &mut impl Write, coverage: &Coverage) -> io::Result<()> {
    const CALL_ADVICE_THRESHOLD: usize = 10;
    let include_calls = coverage.unresolved_calls >= CALL_ADVICE_THRESHOLD
        || coverage.policy_failures.contains(&"unresolved_calls");
    let advice = gap_advice(coverage, include_calls);
    if advice.is_empty() {
        return Ok(());
    }
    writeln!(out, "Improve coverage")?;
    for suggestion in advice {
        writeln!(out, "  - {suggestion}")?;
    }
    if include_calls
        && let Some((file, site)) = coverage
            .unresolved_sites
            .iter()
            .find_map(|(file, sites)| sites.first().map(|site| (file, site)))
    {
        writeln!(
            out,
            "    First unresolved call at {file}:{}:{}",
            site.line, site.column
        )?;
    }
    writeln!(
        out,
        "  Run strato check --explain-coverage with the same selection to inspect affected files."
    )
}

#[derive(Serialize)]
struct Report<'a> {
    version: &'static str,
    strato: &'static str,
    scan: &'a ScanMetadata,
    project_root: &'a str,
    config: Option<PathBuf>,
    selected_only: bool,
    first_party_modules: &'a [String],
    respect_gitignore: bool,
    exclude: &'a [String],
    stub_paths: Vec<&'a str>,
    environment: Environment<'a>,
    catalog: CatalogSummary,
    coverage: &'a Coverage,
    warnings: &'a [ReportWarning],
    advice: Vec<&'static str>,
    exit_code: i32,
}

#[derive(Serialize)]
struct Environment<'a> {
    python_version: &'a str,
    platform: &'static str,
    site_packages: Option<Vec<&'a str>>,
    metadata_source: &'static str,
    metadata_directories: BTreeSet<String>,
}

impl<'a> Report<'a> {
    fn new(
        options: &'a AnalysisOptions,
        config: &'a StratoConfig,
        run: &'a AnalysisOutput,
    ) -> Self {
        let coverage = &run.coverage;
        let site_packages = coverage
            .site_packages
            .as_ref()
            .map(|paths| paths.iter().map(|p| p.as_str()).collect::<Vec<_>>());
        let (metadata_source, metadata_directories): (_, BTreeSet<String>) =
            if options.site_packages.is_empty() {
                (
                    "resolver",
                    site_packages
                        .iter()
                        .flatten()
                        .map(|s| (*s).to_owned())
                        .collect(),
                )
            } else {
                (
                    "explicit",
                    options
                        .site_packages
                        .iter()
                        .map(|p| p.display().to_string())
                        .collect(),
                )
            };
        let mut advice = Vec::new();
        if metadata_directories.is_empty() {
            advice.push("No metadata directories detected. Activate the project environment or pass --site-packages DIR to check installed versions.");
        } else if !options.site_packages.is_empty() {
            advice.push("--site-packages selects version metadata only. Activate the matching Python environment for import resolution.");
        }
        advice.extend(gap_advice(coverage, coverage.unresolved_calls > 0));
        if coverage.findings > 0 {
            advice
                .push("Run strato check with the same selection to inspect blocking call chains.");
        }
        let config_path = match &options.config {
            ConfigSource::Path(path) => Some(path.clone()),
            ConfigSource::Defaults => {
                let path = config.root.join("pyproject.toml");
                path.is_file().then(|| path.into_std_path_buf())
            }
            ConfigSource::BuiltInDefaults => None,
        };
        Self {
            version: "1.0",
            strato: STRATO_VERSION,
            scan: &run.scan,
            project_root: config.root.as_str(),
            config: config_path,
            selected_only: options.selected_only,
            first_party_modules: options.first_party_modules.as_deref().unwrap_or_default(),
            respect_gitignore: config.respect_gitignore,
            exclude: &config.exclude,
            stub_paths: config.stub_paths.iter().map(|p| p.as_str()).collect(),
            environment: Environment {
                python_version: &config.python_version,
                platform: overrides::platform(),
                site_packages,
                metadata_source,
                metadata_directories,
            },
            catalog: overrides::catalog_summary(&config.python_version),
            coverage,
            warnings: &run.report.warnings,
            advice,
            exit_code: run.exit_code,
        }
    }

    fn render(&self, out: &mut impl Write) -> io::Result<()> {
        let c = self.coverage;
        let env = &self.environment;
        writeln!(
            out,
            "Strato {}   Python {}   {}",
            self.strato, env.python_version, env.platform
        )?;
        writeln!(out, "Project root  {}", self.project_root)?;
        writeln!(
            out,
            "Config        {}",
            self.config
                .as_ref()
                .map_or_else(|| "built-in defaults".into(), |p| p.display().to_string())
        )?;
        writeln!(out, "Source roots  {}", c.source_roots.join(", "))?;
        writeln!(out, "Stub paths    {}", list(&self.stub_paths))?;
        writeln!(
            out,
            "Exclude       {}   respect .gitignore  {}",
            list(self.exclude),
            self.respect_gitignore
        )?;
        writeln!(
            out,
            "Scope         full project  {}   baseline  {}   public API  {}",
            self.scan.full_project, self.scan.baseline, self.scan.public_api
        )?;
        writeln!(
            out,
            "Selection     {} selected, {} analyzed, {} failed, {} stubs, {} skipped",
            c.selected_files.len(),
            c.analyzed_files.len(),
            c.failed_files.len(),
            c.stub_files.len(),
            c.skipped.len()
        )?;
        if self.selected_only {
            writeln!(
                out,
                "  --selected-only restricts the graph to selected sources"
            )?;
        }
        if !self.first_party_modules.is_empty() {
            writeln!(
                out,
                "  --first-party {}",
                self.first_party_modules.join(",")
            )?;
        }
        for (path, reason) in c.skipped.iter().take(EXAMPLES) {
            writeln!(out, "  Skipped {path} ({reason})")?;
        }
        self.render_libraries(out)?;
        self.render_coverage(out)
    }

    fn render_libraries(&self, out: &mut impl Write) -> io::Result<()> {
        let env = &self.environment;
        writeln!(
            out,
            "\nImport site-packages  {}",
            env.site_packages
                .as_ref()
                .map_or_else(|| "unknown".into(), list)
        )?;
        writeln!(
            out,
            "Metadata ({})  {}",
            env.metadata_source,
            list(&env.metadata_directories)
        )?;
        writeln!(out, "Library catalog  {}", self.catalog.revision)?;
        writeln!(
            out,
            "  General rules only  {}",
            list(&self.catalog.base_only)
        )?;
        for (name, versions) in &self.catalog.reviewed {
            write!(out, "  {name}  ")?;
            if let Some(decision) = self.coverage.library_overrides.get(*name) {
                let status = match decision.status {
                    Status::Matched => "matched",
                    Status::Unsupported => "unsupported",
                    Status::Ambiguous => "ambiguous",
                    Status::InvalidMetadata => "invalid metadata",
                };
                write!(out, "{} ({status})", list(&decision.versions))?;
            } else {
                write!(out, "no version detected")?;
            }
            writeln!(out, "   reviewed for this target  {}", list(versions))?;
        }

        Ok(())
    }

    fn render_coverage(&self, out: &mut impl Write) -> io::Result<()> {
        let c = self.coverage;
        writeln!(
            out,
            "\nCoverage  {}, {} with missing imports, {}, {} waived, {} baselined",
            count(c.unresolved_calls, "unresolved call"),
            count(c.unresolved_imports.len(), "file"),
            count(c.findings, "finding"),
            c.waived,
            c.baselined
        )?;
        for (file, names) in c.unresolved_imports.iter().take(EXAMPLES) {
            writeln!(out, "  {file}  missing imports  {}", list(names))?;
        }
        let sites = c
            .unresolved_sites
            .iter()
            .flat_map(|(file, sites)| sites.iter().map(move |site| (file, site)));
        for (file, site) in sites.take(EXAMPLES) {
            writeln!(
                out,
                "  {file}:{}:{}  unresolved call",
                site.line, site.column
            )?;
        }
        if c.unresolved_calls > EXAMPLES
            || c.unresolved_imports.len() > EXAMPLES
            || c.skipped.len() > EXAMPLES
        {
            writeln!(
                out,
                "Showing up to {EXAMPLES} examples per category. Use --output json for the complete inventory."
            )?;
        }
        for warning in self.warnings {
            if let Some(file) = &warning.file {
                write!(out, "  {file}  ")?;
            }
            writeln!(out, "warning  {}", warning.message)?;
        }
        for failure in &c.policy_failures {
            writeln!(out, "Coverage gate failed  {failure}")?;
        }
        for advice in &self.advice {
            writeln!(out, "- {advice}")?;
        }
        Ok(())
    }
}

const EXAMPLES: usize = 10;

fn list(values: impl IntoIterator<Item = impl ToString>) -> String {
    let items: Vec<_> = values.into_iter().map(|v| v.to_string()).collect();
    if items.is_empty() {
        "none".into()
    } else {
        items.join(", ")
    }
}
