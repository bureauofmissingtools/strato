//! Human-readable diagnostics with source context.

use std::io::{self, Write};
use strato_core::{
    AnalysisOutput,
    reporter::{Diagnostic, ReportSeverity},
};

pub(crate) fn count(value: usize, noun: &str) -> String {
    let suffix = if value == 1 { "" } else { "s" };
    format!("{value} {noun}{suffix}")
}

pub(crate) fn render(
    out: &mut impl Write,
    analysis: &AnalysisOutput,
    quiet: bool,
) -> io::Result<()> {
    let report = &analysis.report;
    let coverage = &analysis.coverage;
    if report.diagnostics.is_empty() && report.warnings.is_empty() && !quiet {
        writeln!(
            out,
            "No unsuppressed blocking issues found across {}",
            count(coverage.source_files, "source file")
        )?;
    }
    if !quiet && (coverage.unresolved_calls > 0 || !coverage.unresolved_imports.is_empty()) {
        writeln!(
            out,
            "Analysis gaps: {}, {} with missing imports",
            count(coverage.unresolved_calls, "unresolved call"),
            count(coverage.unresolved_imports.len(), "file")
        )?;
    }
    if !quiet && (coverage.waived > 0 || coverage.baselined > 0) {
        writeln!(
            out,
            "{} waived, {} in baseline",
            coverage.waived, coverage.baselined
        )?;
    }
    for failure in &coverage.policy_failures {
        if *failure != "findings" {
            writeln!(out, "Analysis failed: {failure}")?;
        }
    }
    for diagnostic in &report.diagnostics {
        render_diagnostic(out, analysis, diagnostic)?;
    }
    for warning in &report.warnings {
        write!(out, "warning: ")?;
        if let Some(file) = &warning.file {
            write!(out, "{file}: ")?;
        }
        writeln!(out, "{}", warning.message)?;
    }
    if !quiet && (!report.diagnostics.is_empty() || !report.warnings.is_empty()) {
        write!(out, "{}", count(coverage.findings, "finding"))?;
        if coverage.findings != report.diagnostics.len() {
            write!(out, " in {}", count(report.diagnostics.len(), "group"))?;
        }
        writeln!(
            out,
            ", {} across {}",
            count(report.warnings.len(), "warning"),
            count(analysis.source_files, "source file")
        )?;
    }
    Ok(())
}

fn render_diagnostic(
    out: &mut impl Write,
    analysis: &AnalysisOutput,
    diagnostic: &Diagnostic,
) -> io::Result<()> {
    let code = diagnostic.code.as_str();
    let severity = match diagnostic.severity {
        ReportSeverity::Warning => "warning",
        ReportSeverity::Error => "error",
    };
    let site = &diagnostic.primary_location;
    let file = &site.file;
    let line = site.line;
    let column = site.column;
    writeln!(
        out,
        "{file}:{line}:{column}: {severity} {code}: {}",
        diagnostic.message
    )?;
    if let Some(source) = analysis.excerpts.get(&(file.clone(), line)) {
        let prefix: String = source
            .chars()
            .take(column - 1)
            .map(|c| if c == '\t' { '\t' } else { ' ' })
            .collect();
        writeln!(out, "  {line} | {source}")?;
        writeln!(
            out,
            "  {:width$} | {prefix}^",
            "",
            width = line.to_string().len()
        )?;
    }
    let names = diagnostic
        .chain
        .iter()
        .map(|link| link.function.as_str())
        .collect::<Vec<_>>();
    writeln!(out, "  chain: {}", names.join(" -> "))?;
    if let Some(additional) = diagnostic.additional_paths {
        writeln!(
            out,
            "  {} to this site (use --all-paths to expand)",
            count(additional.get(), "more path")
        )?;
    }
    for related in &diagnostic.related_locations {
        if (file, line, column) != (&related.file, related.line, related.column) {
            writeln!(
                out,
                "  {}:{}:{}: {}",
                related.file, related.line, related.column, related.message
            )?;
        }
    }
    let boundary = &diagnostic.intervention_location;
    if (file, line) != (&boundary.file, boundary.line)
        && !diagnostic.related_locations.iter().any(|related| {
            (&related.file, related.line, related.column)
                == (&boundary.file, boundary.line, boundary.column)
        })
    {
        writeln!(
            out,
            "  {}:{}:{}: async boundary",
            boundary.file, boundary.line, boundary.column
        )?;
    }
    writeln!(out, "  help: {}", diagnostic.help)?;
    Ok(())
}
