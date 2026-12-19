//! Review sustained execution on the event loop independently of check.
use std::io::{self, Write};

use crate::{
    args::{ImpactFormat, Project},
    output::text::count,
};
use strato_core::starvation::{Priority, Report, analyze_filtered};

pub(crate) fn run(project: Project, output: ImpactFormat, high_only: bool) -> i32 {
    let (paths, options) = project.into_analysis();
    let report = match analyze_filtered(&paths, &options, high_only) {
        Ok(report) => report,
        Err(error) => return crate::handle_error(error),
    };
    crate::write_output(report.exit_code, |out| match output {
        ImpactFormat::Json => {
            serde_json::to_writer_pretty(&mut *out, &report)?;
            writeln!(out)
        }
        ImpactFormat::Text => render(out, &report),
    })
}

fn render(out: &mut impl Write, report: &Report) -> io::Result<()> {
    let c = &report.coverage;
    writeln!(
        out,
        "Experimental starvation analysis    {}",
        count(c.findings, "potential stall")
    )?;
    if report.filtered != 0 {
        writeln!(
            out,
            "{} omitted by --high-only",
            count(report.filtered, "lower-priority loop")
        )?;
    }
    for d in &report.diagnostics {
        let priority = match d.priority {
            Priority::High => "high",
            Priority::Medium => "medium",
            Priority::Low => "low",
        };
        let reason = match d.iterations {
            Some(n) => format!("Range of {n} iterations"),
            None if d.kind == "busy_loop" => "Unconditional while loop".into(),
            None => "Input-sized loop (iteration count unknown)".into(),
        };
        writeln!(
            out,
            "\n{}:{}:{}  {}  [{priority}] {reason} without a known suspension point",
            d.file, d.line, d.column, d.code
        )?;
        let route = d
            .chain
            .iter()
            .map(|f| format!("{} ({}:{})", f.function, f.file, f.line))
            .collect::<Vec<_>>()
            .join(" -> ");
        writeln!(out, "  {route}")?;
        for evidence in &d.evidence {
            writeln!(out, "  {evidence}")?;
        }
        for name in &d.file_operations {
            writeln!(out, "  Can reach {name}.")?;
        }
        for name in &d.repeated_calls {
            writeln!(out, "  Repeated call to {name}.")?;
        }
        for name in &d.immediate_awaits {
            writeln!(out, "  Awaiting {name} can run synchronously.")?;
        }
    }
    if !report.diagnostics.is_empty() {
        writeln!(
            out,
            "\nMeasure loop lag under realistic load. Consider smaller batches with explicit checkpoints or moving CPU work to a process pool."
        )?;
    }
    for warning in &report.warnings {
        writeln!(out, "Warning: {}", warning.message)?;
    }
    writeln!(
        out,
        "\nCoverage    {} analyzed    {}    {}",
        count(c.analyzed_files.len(), "file"),
        count(c.unresolved_calls, "unresolved call"),
        count(c.warning_count, "warning")
    )?;
    if !c.policy_failures.is_empty() {
        writeln!(out, "Policy failures    {}", c.policy_failures.join(", "))?;
    }
    Ok(())
}
