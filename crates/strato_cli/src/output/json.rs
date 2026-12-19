//! Stream diagnostics and inventory without building an intermediate JSON tree.
use serde::Serialize;
use std::io::{self, Write};
use strato_core::{AnalysisOutput, coverage::Coverage, reporter::Report};

#[derive(Serialize)]
struct Document<'a> {
    #[serde(flatten)]
    report: &'a Report,
    scan: &'a strato_core::ScanMetadata,
    summary: super::summary::Summary<'a>,
    coverage: &'a Coverage,
    exit_code: i32,
}

pub(crate) fn render(out: &mut impl Write, analysis: &AnalysisOutput) -> io::Result<()> {
    serde_json::to_writer_pretty(
        &mut *out,
        &Document {
            report: &analysis.report,
            scan: &analysis.scan,
            summary: super::summary::Summary::new(&analysis.report.diagnostics),
            coverage: &analysis.coverage,
            exit_code: analysis.exit_code,
        },
    )?;
    writeln!(out)
}
