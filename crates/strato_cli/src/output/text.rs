//! Human-readable diagnostics with source context.

use std::io::{self, Write};
use strato_core::{
    AnalysisOutput,
    reporter::{ErrorCode, ReportSeverity},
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
    if report.diagnostics.is_empty() && report.warnings.is_empty() && !quiet {
        writeln!(out, "No blocking issues found")?;
    }
    for diagnostic in &report.diagnostics {
        let code = match diagnostic.code {
            ErrorCode::Strato001 => "STRATO001",
            ErrorCode::Strato002 => "STRATO002",
            ErrorCode::Strato003 => "STRATO003",
            ErrorCode::Strato004 => "STRATO004",
        };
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
        writeln!(out, "  help: {}", diagnostic.help)?;
    }
    for warning in &report.warnings {
        write!(out, "warning: ")?;
        if let Some(file) = &warning.file {
            write!(out, "{file}: ")?;
        }
        writeln!(out, "{}", warning.message)?;
    }
    if !quiet && (!report.diagnostics.is_empty() || !report.warnings.is_empty()) {
        writeln!(
            out,
            "{}, {} across {}",
            count(report.diagnostics.len(), "finding"),
            count(report.warnings.len(), "warning"),
            count(analysis.source_files, "source file")
        )?;
    }
    Ok(())
}
