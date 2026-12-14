//! Stream typed diagnostics directly to the output.
use std::io::{self, Write};
use strato_core::reporter::Report;

pub(crate) fn render(out: &mut impl Write, report: &Report) -> io::Result<()> {
    serde_json::to_writer_pretty(&mut *out, report)?;
    writeln!(out)
}
