//! Rank helper migrations separately from the diagnostics they would remove.
use std::io::{self, Write};

use strato_core::impact::ImpactOutput;

use super::text::count;
use crate::args::ReportFormat;

pub(crate) fn render(
    out: &mut impl Write,
    report: &ImpactOutput,
    format: ReportFormat,
    limit: usize,
) -> io::Result<()> {
    if matches!(format, ReportFormat::Json) {
        serde_json::to_writer_pretty(&mut *out, report)?;
        return writeln!(out);
    }

    let summary = &report.summary;
    writeln!(
        out,
        "Migration impact    {}    {}    {}",
        count(summary.findings, "finding"),
        entries(summary.entries),
        count(summary.terminal_sites, "blocking site")
    )?;
    if summary.module_findings > 0 {
        writeln!(
            out,
            "{} through module initialization. Check when imports first run.",
            count(summary.module_findings, "finding")
        )?;
    }
    if summary.findings_without_helper > 0 {
        writeln!(
            out,
            "{} without a synchronous helper. Review these with strato check.",
            count(summary.findings_without_helper, "finding")
        )?;
    }

    if !report.helpers.is_empty() {
        ranking(out, report, limit)?;
    }
    if !report.plan.is_empty() {
        writeln!(out, "\nCumulative plan")?;
        for (i, step) in report.plan.iter().enumerate() {
            writeln!(out, "  {}. {}  {}", i + 1, step.location, step.name)?;
            writeln!(
                out,
                "     +{} cleared    {} cleared so far    {} remaining",
                step.newly_cleared,
                entries(step.cleared),
                count(step.remaining, "finding")
            )?;
            if !step.remaining_example.is_empty() {
                writeln!(
                    out,
                    "     Still blocking    {}",
                    step.remaining_example.join(" -> ")
                )?;
            }
        }
    }
    if !report.helpers.is_empty() || !report.plan.is_empty() {
        writeln!(
            out,
            "\nProjections assume each fix offloads the helper's blocking work."
        )?;
        writeln!(out, "Run strato check after editing to verify the result.")?;
    }
    coverage(out, report)
}

pub(super) fn entries(n: usize) -> String {
    let noun = if n == 1 { "entry" } else { "entries" };
    format!("{n} async {noun}")
}

fn ranking(out: &mut impl Write, report: &ImpactOutput, limit: usize) -> io::Result<()> {
    writeln!(out, "\nProjected impact of each helper on its own")?;
    writeln!(out, "Cleared  Affected  Removed  Helper definition")?;
    for helper in report.helpers.iter().take(limit) {
        write!(
            out,
            "{:>7}  {:>8}  {:>7}  {}  {}",
            helper.cleared, helper.affected, helper.removed, helper.location, helper.name
        )?;
        if helper.via_module > 0 {
            write!(
                out,
                "  ({} via imports)",
                count(helper.via_module, "finding")
            )?;
        }
        writeln!(out)?;
    }
    if report.helpers.len() > limit {
        writeln!(
            out,
            "Showing {limit} of {} helpers. Use --limit {} for all.",
            report.helpers.len(),
            report.helpers.len()
        )?;
    }
    writeln!(
        out,
        "Affected entries have a reported path through the helper. Cleared entries have no findings left."
    )?;
    writeln!(
        out,
        "Removed counts findings. Repeat --fix FILE:LINE to simulate a sequence of fixes."
    )
}

fn coverage(out: &mut impl Write, report: &ImpactOutput) -> io::Result<()> {
    let c = &report.coverage;
    writeln!(
        out,
        "\nCoverage    {} analyzed    {}    {}",
        count(c.analyzed_files.len(), "file"),
        count(c.unresolved_calls, "unresolved call"),
        count(report.warnings.len(), "warning"),
    )?;
    if !c.unresolved_imports.is_empty() {
        writeln!(
            out,
            "{} with missing imports",
            count(c.unresolved_imports.len(), "file")
        )?;
    }
    if c.selected_files.len() < c.source_files {
        writeln!(
            out,
            "Limited to paths touching {}.",
            count(c.selected_files.len(), "selected file")
        )?;
    }
    if c.waived > 0 || c.baselined > 0 {
        writeln!(out, "{} waived, {} in baseline", c.waived, c.baselined)?;
    }
    if c.unresolved_calls > 0 || !report.warnings.is_empty() || !c.unresolved_imports.is_empty() {
        writeln!(
            out,
            "Results may be incomplete. Use --output json for coverage details."
        )?;
        let advisory = |w: &&strato_core::reporter::ReportWarning| {
            w.kind == strato_core::reporter::WarningKind::LibraryOverride
        };
        for warning in report
            .warnings
            .iter()
            .filter(advisory)
            .chain(report.warnings.iter().filter(|w| !advisory(w)).take(3))
        {
            write!(out, "warning: ")?;
            if let Some(file) = &warning.file {
                write!(out, "{file}: ")?;
            }
            writeln!(out, "{}", warning.message)?;
        }
    }
    for failure in &c.policy_failures {
        writeln!(out, "Analysis failed: {failure}")?;
    }
    Ok(())
}
