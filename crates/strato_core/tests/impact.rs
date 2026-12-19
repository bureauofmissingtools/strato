//! Compare graph projections with independent analyses of the edited sources.
use std::{collections::BTreeSet, fs};

use strato_core::{AnalysisOptions, analyze_impact, analyze_path_with_options};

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
