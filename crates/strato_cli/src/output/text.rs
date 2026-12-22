//! Human-readable diagnostics with source context.

use super::summary::Summary;
use std::{
    collections::BTreeSet,
    io::{self, Write},
};
use strato_core::{
    AnalysisOutput,
    impact::Projections,
    reporter::{Diagnostic, ReportChainLink, ReportSeverity},
};

pub(crate) fn count(value: usize, noun: &str) -> String {
    let suffix = if value == 1 { "" } else { "s" };
    format!("{value} {noun}{suffix}")
}

pub(crate) fn render(
    out: &mut impl Write,
    analysis: &AnalysisOutput,
    quiet: bool,
    details: bool,
    projections: &Projections,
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
    if !details && !report.diagnostics.is_empty() {
        render_priorities(out, analysis, projections, quiet)?;
    } else {
        for diagnostic in &report.diagnostics {
            render_diagnostic(out, analysis, diagnostic, quiet)?;
        }
    }
    let warning_limit = if details { usize::MAX } else { 3 };
    for warning in report.warnings.iter().take(warning_limit) {
        write!(out, "warning: ")?;
        if let Some(file) = &warning.file {
            write!(out, "{file}: ")?;
        }
        writeln!(out, "{}", warning.message)?;
    }
    if report.warnings.len() > warning_limit {
        writeln!(
            out,
            "{}. Use --details to see all warnings.",
            count(report.warnings.len() - warning_limit, "more warning")
        )?;
    }
    if !quiet {
        crate::coverage::render_advice(out, coverage)?;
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

pub(crate) fn candidates(diagnostics: &[Diagnostic]) -> BTreeSet<ReportChainLink> {
    let summary = Summary::new(diagnostics);
    if summary.visible().take(2).count() < 2 {
        return BTreeSet::new();
    }
    summary
        .visible()
        .map(|c| c.owner)
        .filter(|owner| owner.is_first_party && !owner.is_async)
        .cloned()
        .collect()
}

fn render_overview(
    out: &mut impl Write,
    summary: &Summary<'_>,
    projections: &Projections,
) -> io::Result<()> {
    use strato_core::propagator::SourceContext;

    writeln!(out, "Async entry             Paths    Sites")?;
    for (origin, counts) in &summary.origins {
        let name = match origin {
            SourceContext::Application => "Application/library",
            SourceContext::Test => "Tests",
            SourceContext::Example => "Examples",
        };
        writeln!(out, "{name:<22} {:>6}   {:>6}", counts.paths, counts.sites)?;
    }
    writeln!(
        out,
        "{:<22} {:>6}   {:>6}",
        "Total", summary.paths, summary.sites
    )?;
    if !summary.origins.contains_key(&SourceContext::Application) {
        writeln!(
            out,
            "Only tests or examples start these paths. Verify application callers before optimizing."
        )?;
    }
    if !projections.is_empty() {
        let scope = if summary.origins.contains_key(&SourceContext::Application) {
            "application entries"
        } else {
            "tests and examples"
        };
        writeln!(
            out,
            "\nProjected impact on {scope}, one helper at a time. Use --impact to compare helpers."
        )?;
    }
    Ok(())
}

fn render_priorities(
    out: &mut impl Write,
    analysis: &AnalysisOutput,
    projections: &Projections,
    quiet: bool,
) -> io::Result<()> {
    let summary = Summary::new(&analysis.report.diagnostics);
    if !quiet {
        render_overview(out, &summary, projections)?;
    }
    let mut shown = 0;
    for c in summary.ranked(projections).into_iter().take(3) {
        shown += 1;
        if !quiet {
            render_priority(out, c, shown, projections)?;
        }
        render_diagnostic(out, analysis, c.diagnostic, quiet)?;
        if !quiet && c.guidance != c.diagnostic.help {
            writeln!(out, "  review: {}", c.guidance)?;
        }
    }
    if analysis.report.diagnostics.len() > shown {
        writeln!(
            out,
            "{}. Use --details for all groups or --all-paths for every caller.",
            count(analysis.report.diagnostics.len() - shown, "more group")
        )?;
    }
    Ok(())
}

fn render_priority(
    out: &mut impl Write,
    c: &super::summary::Candidate<'_>,
    shown: usize,
    projections: &Projections,
) -> io::Result<()> {
    use super::summary::role;

    let ctx = c.context;
    let framework = ctx.framework.map_or(String::new(), |f| format!("{f} "));
    let repeated = if ctx.repeated { ", in a loop" } else { "" };
    let mut paths = count(c.paths, "path");
    if c.application_paths > 0 && c.application_paths != c.paths {
        paths = format!("{} application / {paths} total", c.application_paths);
    }
    writeln!(
        out,
        "\n{shown}. {} · {} · {framework}{}{repeated} · {paths}, {}",
        c.function,
        c.categories
            .iter()
            .map(|x| x.as_str())
            .collect::<Vec<_>>()
            .join(" + "),
        role(ctx),
        count(c.sites, "site")
    )?;
    if let Some(p) = projections.get(c.owner) {
        writeln!(
            out,
            "  Offloading {} would clear {} of {} and remove {}.",
            p.location,
            p.cleared,
            super::impact::entries(p.affected),
            count(p.removed, "finding")
        )?;
    }
    writeln!(out, "  priority: {}", c.rationale)?;
    if c.operations.len() > 1 {
        writeln!(
            out,
            "  operations: {}",
            c.operations.iter().copied().collect::<Vec<_>>().join(", ")
        )?;
    }
    Ok(())
}

fn render_diagnostic(
    out: &mut impl Write,
    analysis: &AnalysisOutput,
    diagnostic: &Diagnostic,
    quiet: bool,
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
    if !quiet && let Some(source) = analysis.excerpts.get(&(file.clone(), line)) {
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
    if quiet {
        return Ok(());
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
    let level = match diagnostic.confidence.level {
        strato_core::reporter::ConfidenceLevel::High => "high",
        strato_core::reporter::ConfidenceLevel::Conditional => "conditional",
    };
    writeln!(
        out,
        "  confidence: {level} · {}",
        diagnostic.confidence.reason
    )?;
    writeln!(out, "  help: {}", diagnostic.help)?;
    Ok(())
}
