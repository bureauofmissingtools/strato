//! CLI tests for impact analysis, including graph cuts and report policy.

use std::{fs, path::Path, process::Command};

use serde_json::{Value, json};
use tempfile::TempDir;

fn project(source: &str) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("pyproject.toml"), "[tool.strato]\n").unwrap();
    fs::write(dir.path().join("main.py"), source).unwrap();
    dir
}

fn run(root: &Path, args: &[&str], exit: i32) -> String {
    let result = Command::new(env!("CARGO_BIN_EXE_strato"))
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(exit), "{result:?}");
    let stream = if exit == 2 {
        assert!(result.stdout.is_empty(), "{result:?}");
        result.stderr
    } else {
        assert!(result.stderr.is_empty(), "{result:?}");
        result.stdout
    };
    String::from_utf8(stream).unwrap()
}

fn impact(root: &Path, args: &[&str], exit: i32) -> Value {
    let args = [&["impact", "--output", "json"][..], args].concat();
    let report: Value = serde_json::from_str(&run(root, &args, exit)).unwrap();
    assert_eq!(report["version"], "1.0");
    assert_eq!(report["exit_code"], exit);
    report
}

const OVERLAP: &str = "import time, asyncio
def common(): time.sleep(1)
def extra(): time.sleep(2)
async def shared(): common()
async def first(): await shared()
async def second(): await shared()
async def both(): common(); extra()
async def mixed(): common(); time.sleep(3)
async def safe(): await asyncio.to_thread(common)
";

#[test]
fn counts_entries_even_when_two_share_a_fingerprint_and_keeps_direct_calls() {
    let dir = project(OVERLAP);
    let args = ["--fix", "main.py:2", "--fix", "main.py:3", "--limit", "1"];
    let report = impact(dir.path(), &args, 0);
    let summary = &report["summary"];
    assert_eq!(summary["entries"], 4);
    assert_eq!(summary["findings"], 6);
    assert_eq!(summary["terminal_sites"], 3);
    assert_eq!(summary["findings_without_helper"], 1);
    assert_eq!(report["coverage"]["policy_failures"], json!([]));
    assert_eq!(report["helpers"].as_array().unwrap().len(), 2);
    let common = &report["helpers"][0];
    assert_eq!(common["location"], "main.py:2");
    assert_eq!(common["affected"], 4);
    assert_eq!(common["cleared"], 2);
    assert_eq!(common["removed"], 4);
    assert_eq!(common["remaining"], 2);
    assert_eq!(report["helpers"][1]["cleared"], 0);
    let plan = &report["plan"];
    assert_eq!(plan[0]["newly_cleared"], 2);
    assert_eq!(plan[1]["newly_cleared"], 1);
    assert_eq!(plan[1]["cleared"], 3);
    assert_eq!(plan[1]["remaining"], 1);
    // The same set of fixes in another order has different marginal gains.
    let reverse = impact(dir.path(), &["--fix", "main.py:3", "--fix", "main.py:2"], 0);
    assert_eq!(reverse["plan"][0]["newly_cleared"], 0);
    assert_eq!(reverse["plan"][1]["newly_cleared"], 3);
    assert_eq!(reverse["plan"][1]["remaining"], 1);
}

#[test]
fn alternative_route_keeps_entry_until_both_arms_are_removed() {
    let dir = project(
        "import time
def sink(): time.sleep(1)
def left(): sink()
def right(): sink()
def either(): left(); right()
async def handle(): either()
",
    );
    let result = impact(dir.path(), &["--fix", "main.py:3", "--fix", "main.py:4"], 0);
    assert_eq!(result["summary"]["findings"], 1);
    assert_eq!(result["plan"][0]["removed"], 0);
    assert_eq!(result["plan"][0]["cleared"], 0);
    assert_eq!(result["plan"][1]["newly_cleared"], 1);
    assert_eq!(result["plan"][1]["remaining"], 0);
    assert!(
        result["plan"][0]["remaining_example"]
            .as_array()
            .unwrap()
            .iter()
            .any(|link| link.as_str().unwrap().contains("right"))
    );
    assert_eq!(result["plan"][1]["remaining_example"], json!([]));
    let text = run(dir.path(), &["impact", "--fix", "main.py:3"], 0);
    assert!(
        text.lines().any(|line| line.contains("Still blocking")
            && line.contains("right")
            && line.contains("time.sleep")),
        "{text}"
    );
}

#[test]
fn text_ranking_is_limited_but_plan_is_complete_and_ignores_check_format() {
    let dir = project(OVERLAP);
    fs::write(
        dir.path().join("pyproject.toml"),
        "[tool.strato]\noutput_format='sarif'\n",
    )
    .unwrap();
    let args = [
        "impact",
        "--limit",
        "1",
        "--fix",
        "main.py:3",
        "--fix",
        "main.py:2",
    ];
    let text = run(dir.path(), &args, 0);
    let (ranking, plan) = text.split_once("Cumulative plan").unwrap();
    assert!(ranking.contains("4 async entries"), "{text}");
    assert!(ranking.contains("Cleared  Affected  Removed"), "{text}");
    assert!(ranking.contains("main.py:2"), "{text}");
    assert!(!ranking.contains("main.py:3"), "{text}");
    assert!(ranking.contains("Showing 1 of 2"), "{text}");
    assert!(plan.contains("1. main.py:3"), "{text}");
    assert!(plan.contains("2. main.py:2"), "{text}");
    assert!(plan.contains("1 finding remaining"), "{text}");
    assert!(plan.contains("Run strato check"), "{text}");
    assert!(!text.contains(dir.path().to_str().unwrap()));
}

#[test]
fn filters_apply_to_each_simulated_graph_and_cache_does_not_change_results() {
    let dir = project(
        "from shared import load
async def route(): load()
async def muted(): load()  # noqa: STRATO002
",
    );
    let root = dir.path();
    fs::write(
        root.join("shared.py"),
        "import time\ndef load(): time.sleep(1)\n",
    )
    .unwrap();
    fs::write(
        root.join("other.py"),
        "import time\nasync def separate(): time.sleep(2)\n",
    )
    .unwrap();
    let args = [
        "impact",
        "main.py",
        "--output",
        "json",
        "--fix",
        "shared.py:2",
    ];
    let cached = run(root, &[&args[..], &["--cache"]].concat(), 0);
    for cache in ["--cache", "--no-cache"] {
        assert_eq!(cached, run(root, &[&args[..], &[cache]].concat(), 0));
    }
    let result: Value = serde_json::from_str(&cached).unwrap();
    assert_eq!(result["summary"]["entries"], 1);
    assert_eq!(result["coverage"]["waived"], 1);
    assert_eq!(result["plan"][0]["remaining"], 0);
    run(
        root,
        &["check", "main.py", "--write-baseline", "base.json"],
        0,
    );
    let after = impact(root, &["main.py", "--baseline", "base.json"], 0);
    assert_eq!(after["coverage"]["baselined"], 1);
    assert_eq!(after["summary"]["findings"], 0);
    assert_eq!(after["helpers"], json!([]));
}

#[test]
fn gaps_are_visible_and_only_coverage_failures_trip_strict() {
    let dir = project("import missing_pkg\nasync def main(fn): fn()\n");
    let root = dir.path();
    let text = run(root, &["impact"], 0);
    assert!(text.contains("1 unresolved call"), "{text}");
    assert!(text.contains("1 file with missing imports"), "{text}");
    assert!(text.contains("missing_pkg"), "{text}");
    assert!(text.contains("incomplete"), "{text}");
    let strict = impact(root, &["--strict"], 1);
    assert_eq!(
        strict["coverage"]["policy_failures"],
        json!(["analysis_warnings", "unresolved_calls"])
    );
    assert_eq!(strict["summary"]["findings"], 0);
    let bad = project("async def broken(:\n");
    let report = impact(bad.path(), &[], 3);
    assert_eq!(report["coverage"]["failed_files"], json!(["main.py"]));
}

#[test]
fn invalid_arguments_and_selectors_fail_without_an_impact_report() {
    let dir = project(OVERLAP);
    let root = dir.path();
    for invalid in ["main.py", "main.py:0", "missing.py:2", "main.py:999"] {
        let message = run(root, &["impact", "--fix", invalid, "--output", "json"], 2);
        assert!(message.contains(invalid), "{message}");
    }
    for args in [
        &["impact", "--fix", "main.py:2", "--fix", "main.py:2"][..],
        &["impact", "--output", "sarif"],
        &["impact", "--limit", "0"],
        &["impact", "--cache", "--no-cache"],
        &["impact", "--config", "missing.toml"],
        &["impact", "--python-version", "3.42"],
        &["check", "--baseline", "a", "--write-baseline", "b"],
    ] {
        assert_ne!(run(root, args, 2), "");
    }
}

#[test]
fn shared_helper_preserves_argument_guards_and_offload_boundaries() {
    let dir = project(
        "import asyncio, time
def lookup(refresh=False):
    if refresh:
        time.sleep(1)
def forward(refresh): lookup(refresh)
async def cached(): forward(False)
async def live(): forward(True)
async def worker(): await asyncio.to_thread(lookup, True)
",
    );
    let result = impact(dir.path(), &["--fix", "main.py:5", "--strict"], 0);
    assert_eq!(result["summary"]["findings"], 1);
    assert_eq!(result["summary"]["entries"], 1);
    assert_eq!(result["plan"][0]["remaining"], 0);
    assert_eq!(result["plan"][0]["newly_cleared"], 1);
}

#[test]
fn distinguishes_import_side_effects_from_normal_calls() {
    let dir = project("async def route():\n    import cold\n");
    fs::write(
        dir.path().join("cold.py"),
        "import time\ndef initialize(): time.sleep(1)\ninitialize()\n",
    )
    .unwrap();
    let report = impact(dir.path(), &[], 0);
    assert_eq!(report["summary"]["module_findings"], 1);
    assert_eq!(report["helpers"].as_array().unwrap().len(), 1);
    assert_eq!(report["helpers"][0]["via_module"], 1);
    assert_eq!(report["helpers"][0]["location"], "cold.py:2");
    let text = run(dir.path(), &["impact"], 0);
    assert!(text.contains("module initialization"), "{text}");
    assert!(text.contains("1 finding via imports"), "{text}");
}

#[test]
fn same_line_definitions_round_trip_their_printed_selectors() {
    let dir = project(
        "import time
a = lambda: time.sleep(1); b = lambda: time.sleep(2)
async def main(): a(); b()
",
    );
    let root = dir.path();
    let report = impact(root, &[], 0);
    let helpers = &report["helpers"];
    let first = helpers[0]["location"].as_str().unwrap();
    let second = helpers[1]["location"].as_str().unwrap();
    assert_ne!(first, second);
    for location in [first, second] {
        assert!(location.starts_with("main.py:2:"));
    }
    let projected = impact(root, &["--fix", first, "--fix", second], 0);
    assert_eq!(projected["plan"][0]["remaining"], 1);
    assert_eq!(projected["plan"][1]["remaining"], 0);
    assert!(run(root, &["impact", "--fix", "main.py:2"], 2).contains("main.py:2"));
}
