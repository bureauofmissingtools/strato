//! A buffered file provides `peek()`, unlike an in-memory `BytesIO`.
use strato_core::{AnalysisOptions, analyze_path_with_options};

#[test]
fn missing_peek_fallback_is_specific_to_the_exception_and_the_guarded_operation() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("main.py"),
        r#"from io import BufferedReader, BytesIO
from typing import BinaryIO, cast

class Reader:
    def __init__(self, fo: BinaryIO):
        self.fo = fo

    def peek(self, n: int):
        try:
            return cast(BufferedReader, self.fo).peek(n)
        except AttributeError:
            pos = self.fo.tell()
            result = self.fo.read(n)
            self.fo.seek(pos)
            return result

    def recover(self):
        try:
            return cast(BufferedReader, self.fo).peek(5)
        except OSError:
            self.fo.seek(0)

    def lookup(self, config):
        try:
            size = config.size
            return cast(BufferedReader, self.fo).peek(size)
        except AttributeError:
            self.fo.seek(0)

    def rewind(self):
        self.fo.seek(0)

async def check(config):
    with open("data", "rb") as stream:
        Reader(stream).peek(5)
        Reader(stream).recover()
        Reader(stream).lookup(config)
        Reader(stream).rewind()
    Reader(BytesIO()).peek(5)
"#,
    )
    .unwrap();
    let options = AnalysisOptions {
        group_by_site: false,
        ..AnalysisOptions::defaults()
    };
    let analysis = analyze_path_with_options(dir.path(), &options).unwrap();
    assert_eq!(analysis.report.warnings, []);
    let mut sites = analysis
        .report
        .diagnostics
        .iter()
        .map(|d| {
            (
                d.intervention_location.line,
                d.terminal_location.line,
                d.chain.last().unwrap().function.as_str(),
            )
        })
        .collect::<Vec<_>>();
    sites.sort_unstable();
    // The missing-method fallback at 14 cannot run on a BufferedReader.
    // A genuine I/O failure at 19 or missing config.size at 25 can reach
    // the other handlers. The BytesIO fallback performs no disk I/O.
    assert_eq!(
        sites,
        [
            (34, 34, "builtins.open"),
            (35, 10, "_io.BufferedReader.peek"),
            (36, 19, "_io.BufferedReader.peek"),
            (36, 21, "io.BufferedReader.seek"),
            (37, 26, "_io.BufferedReader.peek"),
            (37, 28, "io.BufferedReader.seek"),
            (38, 31, "io.BufferedReader.seek"),
        ]
    );
}
