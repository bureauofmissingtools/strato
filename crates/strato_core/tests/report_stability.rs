//! Regression coverage for policy identities, source ranges and context-sensitive paths.

use std::{collections::BTreeSet, fs};
use strato_core::{
    AnalysisOptions, analyze_path_with_options,
    reporter::{Diagnostic, ErrorCode},
};

fn diagnostics(source: &str, group: bool) -> Vec<Diagnostic> {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("pyproject.toml"), "[tool.strato]\n").unwrap();
    fs::write(root.path().join("main.py"), source).unwrap();
    let mut options = AnalysisOptions::defaults();
    options.group_by_site = group;
    let result = analyze_path_with_options(root.path(), &options).unwrap();
    assert!(
        result.report.warnings.is_empty(),
        "{:?}",
        result.report.warnings
    );
    result.report.diagnostics
}

#[test]
fn retaining_individual_paths_preserves_grouped_report_and_policy() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("pyproject.toml"), "[tool.strato]\n").unwrap();
    fs::write(
        root.path().join("main.py"),
        r"import time
def load(): time.sleep(1)
async def a(): load()
async def b(): load()
async def waived(): load()  # noqa: STRATO002
",
    )
    .unwrap();
    let mut options = AnalysisOptions::defaults();
    let expanded = analyze_path_with_options(root.path(), &options).unwrap();
    assert_eq!(expanded.report.diagnostics.len(), 2);
    options.group_by_site = true;
    let grouped = analyze_path_with_options(root.path(), &options).unwrap();
    assert_eq!(grouped.report.diagnostics.len(), 1);
    assert_eq!(grouped.coverage.waived, 1);
    options.retain_paths = true;
    let mut retained = analyze_path_with_options(root.path(), &options).unwrap();
    assert_eq!(
        retained.individual_paths.take().unwrap(),
        expanded.report.diagnostics
    );
    assert_eq!(retained, grouped);
}

#[test]
fn repeated_interventions_are_distinct_and_stable_across_checkouts() {
    let source =
        "import time\ndef load(): time.sleep(5)\nasync def run():\n    load()\n    load()\n";
    let first = diagnostics(source, false);
    assert_eq!(first.len(), 2);
    assert_eq!(first[0].intervention_location.line, 4);
    assert_eq!(first[1].intervention_location.line, 5);
    assert_ne!(first[0].fingerprint, first[1].fingerprint);
    assert_eq!(first[0].terminal_fingerprint, first[1].terminal_fingerprint);
    assert_eq!(first[0].terminal_location.line, 2);
    let shifted = diagnostics(&format!("# generated header\n{source}    load()\n"), false);
    assert_eq!(shifted.len(), 3);
    for (before, after) in first.iter().zip(&shifted) {
        assert_eq!(before.fingerprint, after.fingerprint);
        assert_eq!(before.terminal_fingerprint, after.terminal_fingerprint);
    }
    let grouped = diagnostics(source, true);
    assert_eq!(grouped.len(), 1);
    assert_eq!(grouped[0].additional_paths.unwrap().get(), 1);
    assert_eq!(grouped[0].primary_location.line, 2);
}

#[test]
fn direct_code_and_fingerprint_do_not_depend_on_an_outer_async_caller() {
    let source = "import time\nasync def run(): time.sleep(3)\n";
    let before = diagnostics(source, false);
    let after = diagnostics(&format!("{source}async def outer(): await run()\n"), false);
    assert_eq!(before.len(), 1);
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].code, ErrorCode::Strato001);
    assert_eq!(after[0].message, before[0].message);
    assert_eq!(after[0].fingerprint, before[0].fingerprint);
    assert_eq!(
        after[0].terminal_fingerprint,
        before[0].terminal_fingerprint
    );
    assert_eq!(after[0].chain[0].function, "outer");
}

#[test]
fn only_guard_compatible_paths_survive_including_reconvergence() {
    let source = r"
import time
def guarded(enabled=True):
    if enabled:
        time.sleep(1)
def branch():
    guarded(False)
    guarded(True)
async def test():
    guarded(False)
    branch()
    guarded()
    guarded(enabled=False)
    guarded(True)
";
    let hits = diagnostics(source, false);
    let lines = hits
        .iter()
        .map(|hit| hit.intervention_location.line)
        .collect::<Vec<_>>();
    assert_eq!(lines, [11, 12, 14]);
    let terminals = hits
        .iter()
        .map(|d| &d.terminal_fingerprint)
        .collect::<BTreeSet<_>>();
    assert_eq!(terminals.len(), 1);
}

#[test]
fn multiline_and_non_ascii_ranges_have_exclusive_unicode_end_columns() {
    let source =
        "import time\nasync def handler():\n    数 = time.sleep(\n        1)\n    print(数)\n";
    let hits = diagnostics(source, false);
    assert_eq!(hits.len(), 1);
    let site = &hits[0].primary_location;
    assert_eq!((site.line, site.column), (3, 9));
    assert_eq!((site.end_line, site.end_column), (Some(4), Some(11)));
}

#[test]
fn forwarded_constructor_defaults_prune_only_incompatible_guards() {
    let source = r"
import time
def encode(payload, data):
    if data is not None and not isinstance(data, dict):
        time.sleep(1)
    if payload is not None:
        time.sleep(2)
class Request:
    def __init__(self, content=None, data=None, stream=None):
        if stream is None:
            encode(content, data=data)
async def send():
    Request()
    Request(data=True)
    Request(content=True)
    Request(content=True, stream=object())
";
    let hits = diagnostics(source, false);
    let lines = hits
        .iter()
        .map(|hit| (hit.intervention_location.line, hit.terminal_location.line))
        .collect::<Vec<_>>();
    assert_eq!(lines, [(14, 5), (15, 7)]);
}

#[test]
fn anonymous_calls_survive_byte_offset_changes_and_redefinitions_are_distinct() {
    let source = r"
import time
async def route():
    time.sleep(1)
async def route():
    time.sleep(1)
async def other():
    (lambda: time.sleep(1))()
";
    let before = diagnostics(source, false);
    let after = diagnostics(&format!("# leading comment\n{source}"), false);
    assert_eq!(before.len(), 3);
    assert_eq!(after.len(), 3);
    assert_ne!(
        before[0].terminal_fingerprint,
        before[1].terminal_fingerprint
    );
    for (a, b) in before.iter().zip(after) {
        assert_eq!(a.fingerprint, b.fingerprint);
        assert_eq!(a.terminal_fingerprint, b.terminal_fingerprint);
    }
}

#[test]
fn nested_async_baseline_counts_entries_before_grouping_and_honors_selection() {
    let root = tempfile::tempdir().unwrap();
    let write = |file, text| fs::write(root.path().join(file), text).unwrap();
    write("pyproject.toml", "[tool.strato]\n");
    write(
        "a.py",
        "from middle import run\nasync def a(): await run()\n",
    );
    write(
        "b.py",
        "from middle import run\nasync def b(): await run()\n",
    );
    write(
        "middle.py",
        "from common import load\nasync def run():\n    load()\n",
    );
    write("common.py", "import time\ndef load(): time.sleep(1)\n");
    let baseline = root.path().join("baseline.json");
    let mut options = AnalysisOptions::defaults();
    options.group_by_site = true;
    options.write_baseline = Some(baseline.clone());
    let before = analyze_path_with_options(root.path(), &options).unwrap();
    assert_eq!(before.coverage.findings, 2);
    assert_eq!(before.report.diagnostics.len(), 1);
    write(
        "middle.py",
        "from common import load\nasync def run():\n    load()\n    load()\n",
    );
    options.write_baseline = None;
    options.baseline = Some(baseline);
    for (file, count) in [("a.py", 1), ("middle.py", 2), ("common.py", 2)] {
        for group in [false, true] {
            options.group_by_site = group;
            let after = analyze_path_with_options(root.path().join(file), &options).unwrap();
            assert_eq!(after.coverage.baselined, count);
            assert_eq!(after.coverage.findings, count);
            assert_eq!(
                after.report.diagnostics.len(),
                if group { 1 } else { count }
            );
            for d in &after.report.diagnostics {
                assert_eq!(d.intervention_location.line, 4);
                assert_ne!(d.fingerprint, before.report.diagnostics[0].fingerprint);
            }
        }
    }
}

#[test]
fn selected_longer_path_survives_reconvergence() {
    let root = tempfile::tempdir().unwrap();
    let write = |file, text| fs::write(root.path().join(file), text).unwrap();
    write("pyproject.toml", "[tool.strato]\n");
    write(
        "main.py",
        "from common import load\nfrom other import indirect\ndef branch():\n    load()\n    indirect()\nasync def main(): branch()\n",
    );
    write(
        "other.py",
        "from common import load\ndef indirect(): load()\n",
    );
    write("common.py", "import time\ndef load(): time.sleep(1)\n");
    for group in [false, true] {
        let mut options = AnalysisOptions::defaults();
        options.group_by_site = group;
        let result = analyze_path_with_options(root.path().join("other.py"), &options).unwrap();
        assert_eq!(result.coverage.findings, 1);
        let hit = &result.report.diagnostics[0];
        assert_eq!(hit.chain[2].file.as_deref(), Some("other.py"));
    }
}

#[test]
fn selected_implicit_and_callback_forwarders_participate_in_the_path() {
    let root = tempfile::tempdir().unwrap();
    let write = |file, text| fs::write(root.path().join(file), text).unwrap();
    write("pyproject.toml", "[tool.strato]\n");
    write(
        "main.py",
        "from callbacks import invoke, Measured\nfrom common import load\nasync def run(obj: Measured):\n    invoke(load)\n    return len(obj)\n",
    );
    write(
        "callbacks.py",
        "from common import load\ndef invoke(callback): return callback()\nclass Measured:\n    def __len__(self): return load()\n",
    );
    write(
        "common.py",
        "import time\ndef load():\n    time.sleep(1)\n    return 1\n",
    );
    for group in [false, true] {
        let mut options = AnalysisOptions::defaults();
        options.group_by_site = group;
        let result = analyze_path_with_options(root.path().join("callbacks.py"), &options).unwrap();
        assert_eq!(result.coverage.findings, 2);
        let hits = result.report.diagnostics;
        assert_eq!(hits[0].code, ErrorCode::Strato002);
        assert_eq!(hits[1].code, ErrorCode::Strato004);
        assert_eq!(hits[0].terminal_fingerprint, hits[1].terminal_fingerprint);
        assert_ne!(hits[0].fingerprint, hits[1].fingerprint);
    }
}

#[test]
fn repeated_async_forwarder_calls_share_the_inline_intervention() {
    let source = r"import time
class Service:
    def __init__(self):
        time.sleep(1)
async def start(cls):
    return cls()
async def wait(fn):
    fn(1)
async def handler():
    await start(Service)
    await start(Service)
    await wait(time.sleep)
    await wait(time.sleep)
";
    let expanded = diagnostics(source, false);
    let grouped = diagnostics(source, true);
    assert_eq!(expanded.len(), 2);
    assert_eq!(expanded[0].intervention_location.line, 6);
    assert_eq!(expanded[1].intervention_location.line, 8);
    assert_eq!(grouped, expanded);
    let sync = source
        .replace("async def start", "def start")
        .replace("await start", "start");
    assert_eq!(diagnostics(&sync, false).len(), 3);
    assert_eq!(diagnostics(&sync, true).len(), 2);
}
