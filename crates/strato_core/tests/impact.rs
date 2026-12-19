//! Compare graph projections with independent analyses of the edited sources.
use std::{collections::BTreeSet, fs};

use strato_core::{AnalysisOptions, analyze_impact, analyze_path_with_options};

#[test]
fn a_safe_test_call_does_not_hide_an_application_entry() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let options = AnalysisOptions::defaults();
    fs::write(
        root.join("app.py"),
        "import time
async def send(slow=True):
    if slow: time.sleep(1)
",
    )
    .unwrap();
    let before = analyze_path_with_options(root, &options).unwrap();
    assert_eq!(before.report.diagnostics.len(), 1);
    fs::create_dir(root.join("tests")).unwrap();
    fs::write(
        root.join("tests/test_app.py"),
        "from app import send\nasync def test_fast(): await send(False)\n",
    )
    .unwrap();
    let after = analyze_path_with_options(root, &options).unwrap();
    assert_eq!(after.report.diagnostics, before.report.diagnostics);
    let impact = analyze_impact(&[root], &options, &[]).unwrap();
    assert_eq!(impact.summary.entries, 1);
    assert_eq!(impact.summary.findings, 1);
}

#[test]
fn independent_origins_share_a_fix_but_nested_callers_stay_nested() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let options = AnalysisOptions::defaults();
    fs::write(root.join("pyproject.toml"), "[tool.strato]\n").unwrap();
    fs::write(
        root.join("app.py"),
        "import time
def wait(): time.sleep(1)
async def nested(): wait()
async def send(): await nested()
async def _private(slow):
    if slow: time.sleep(2)
",
    )
    .unwrap();
    fs::create_dir(root.join("examples")).unwrap();
    fs::write(
        root.join("examples/client.py"),
        "from app import send\nasync def example(): await send()\n",
    )
    .unwrap();
    let test = root.join("test_app.py");
    fs::write(
        &test,
        "from app import send, _private
async def exercise(): await send()
async def test_send():
    await exercise()
    await _private(False)
",
    )
    .unwrap();
    let result = analyze_path_with_options(root, &options).unwrap();
    let mut origins = result
        .report
        .diagnostics
        .iter()
        .map(|d| d.chain[0].function.as_str())
        .collect::<Vec<_>>();
    origins.sort_unstable();
    assert_eq!(origins, ["example", "send", "test_send"]);
    let impact = analyze_impact(&[root], &options, &["app.py:2".into()]).unwrap();
    assert_eq!(impact.summary.entries, 3);
    assert_eq!(impact.summary.findings, 3);
    assert_eq!(impact.summary.terminal_sites, 1);
    assert_eq!(impact.helpers[0].cleared, 3);
    assert_eq!(impact.plan[0].remaining, 0);

    let selected = analyze_path_with_options(&test, &options).unwrap();
    assert_eq!(selected.report.diagnostics.len(), 1);
    assert_eq!(
        selected.report.diagnostics[0].chain[0].function,
        "test_send"
    );
    assert_eq!(
        analyze_impact(&[test], &options, &[])
            .unwrap()
            .summary
            .entries,
        1
    );
}

#[test]
fn public_api_entries_are_optional_within_the_application() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("app.py"),
        "import time
class Client:
    async def send(self, slow=True):
        if slow: time.sleep(1)
    async def _send(self, slow=True):
        if slow: time.sleep(2)
async def fast():
    async def local(slow=True):
        if slow: time.sleep(3)
    await Client().send(False)
    await Client()._send(False)
    await local(False)
",
    )
    .unwrap();
    let options = AnalysisOptions::defaults();
    assert_eq!(
        analyze_path_with_options(root, &options)
            .unwrap()
            .report
            .diagnostics,
        []
    );
    let public = AnalysisOptions {
        public_api: true,
        ..options
    };
    let result = analyze_path_with_options(root, &public).unwrap();
    assert_eq!(result.report.diagnostics.len(), 1);
    assert_eq!(
        result.report.diagnostics[0].chain[0].function,
        "Client.send"
    );
    assert_eq!(
        analyze_impact(&[root], &public, &[])
            .unwrap()
            .summary
            .entries,
        1
    );
}

#[test]
fn projections_match_fresh_scans_for_every_subset_of_overlapping_fixes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("main.py");
    let options = AnalysisOptions {
        group_by_site: false,
        ..AnalysisOptions::defaults()
    };
    // Both arms share a terminal call. One is invisible in the original
    // explanations, but removing both must clear the shared caller.
    let source = "import time, asyncio
def sink(): time.sleep(1)
def left(): sink()
def right(): sink()
def extra(): time.sleep(2)
def either(): left(); right()
async def shared(): either()
async def mixed(): either(); extra()
async def direct(): extra(); time.sleep(3)
async def safe(): await asyncio.to_thread(either)
";
    let edits = [
        ("main.py:3", "def left(): sink()"),
        ("main.py:4", "def right(): sink()"),
        ("main.py:5", "def extra(): time.sleep(2)"),
    ];
    for mask in 0..8 {
        let mut fixes = Vec::new();
        let mut edited = source.to_owned();
        for (i, (selector, original)) in edits.iter().enumerate() {
            if mask & (1 << i) != 0 {
                fixes.push((*selector).to_owned());
                let (definition, _) = original.split_once(':').unwrap();
                edited = edited.replace(original, &format!("{definition}: pass"));
            }
        }
        fs::write(&file, source).unwrap();
        let impact = analyze_impact(&[root], &options, &fixes).unwrap();
        fs::write(&file, edited).unwrap();
        let actual = analyze_path_with_options(root, &options).unwrap();
        let entries = actual
            .report
            .diagnostics
            .iter()
            .map(|d| &d.chain[0].function)
            .collect::<BTreeSet<_>>();
        let (remaining, cleared) = impact
            .plan
            .last()
            .map_or((impact.summary.findings, 0), |step| {
                (step.remaining, step.cleared)
            });
        assert_eq!(remaining, actual.coverage.findings, "{fixes:?}");
        assert_eq!(impact.summary.entries - cleared, entries.len(), "{fixes:?}");
    }
}

#[test]
fn a_local_annotated_root_is_itself_a_candidate() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("main.py"),
        "from strato import blocking\n@blocking\ndef slow(): pass\nasync def entry(): slow()\n",
    )
    .unwrap();
    let result = analyze_impact(&[root], &AnalysisOptions::defaults(), &[]).unwrap();
    assert_eq!(result.summary.findings_without_helper, 0);
    assert_eq!(result.helpers.len(), 1);
    assert_eq!(result.helpers[0].cleared, 1);

    let path = root.join("baseline.json");
    let writing = AnalysisOptions {
        write_baseline: Some(path.clone()),
        ..AnalysisOptions::defaults()
    };
    assert!(analyze_impact(&[root], &writing, &[]).is_err());
    assert!(!path.exists());
}
