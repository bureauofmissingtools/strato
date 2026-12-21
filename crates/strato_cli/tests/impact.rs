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
    let args = [&["check", "--impact", "--output", "json"][..], args].concat();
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
    let text = run(dir.path(), &["check", "--impact", "--fix", "main.py:3"], 0);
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
        "check",
        "--impact",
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
        "check",
        "--impact",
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
    let text = run(root, &["check", "--impact"], 0);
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
        let message = run(
            root,
            &["check", "--impact", "--fix", invalid, "--output", "json"],
            2,
        );
        assert!(message.contains(invalid), "{message}");
    }
    for args in [
        &[
            "check",
            "--impact",
            "--fix",
            "main.py:2",
            "--fix",
            "main.py:2",
        ][..],
        &["check", "--impact", "--output", "sarif"],
        &["check", "--impact", "--limit", "0"],
        &["check", "--impact", "--cache", "--no-cache"],
        &["check", "--impact", "--config", "missing.toml"],
        &["check", "--impact", "--python-version", "3.42"],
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
    let text = run(dir.path(), &["check", "--impact"], 0);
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
    assert!(run(root, &["check", "--impact", "--fix", "main.py:2"], 2).contains("main.py:2"));
}

#[test]
fn ordinary_check_projects_only_competing_candidates_and_keeps_the_finding_gate() {
    let dir = project(OVERLAP);
    let root = dir.path();
    let text = run(root, &["check"], 1);
    assert!(text.contains("1. common"), "{text}");
    assert!(
        text.contains("clear 2 of 4 async entries and remove 4 findings"),
        "{text}"
    );
    assert!(
        text.contains("clear 0 of 1 async entry and remove 1 finding"),
        "{text}"
    );
    assert!(text.contains("2. mixed"), "{text}");
    assert_eq!(text.matches("Offloading main.py:").count(), 2);
    assert_eq!(text, run(root, &["check", "--max-findings", "6"], 0));
    for args in [
        &["check", "--details"][..],
        &["check", "--quiet"],
        &["check", "--all-paths"],
        &["check", "--output", "json"],
        &["check", "--output", "sarif"],
    ] {
        let output = run(root, args, 1);
        assert!(!output.contains("Projected impact"));
        assert!(!output.contains("--impact"));
    }
    let single =
        project("import time\ndef wait(): time.sleep(1); time.sleep(2)\nasync def go(): wait()\n");
    let text = run(single.path(), &["check"], 1);
    assert!(text.contains("2 findings"));
    assert!(!text.contains("Projected impact"));
}

#[test]
fn cleared_entries_outrank_path_volume_and_test_only_callers() {
    let dir = project(
        "import time
def noisy(): time.sleep(1); time.sleep(2); time.sleep(3)
def shared(): time.sleep(1)
def extra(): time.sleep(1)
async def busy(): noisy(); extra()
async def a(): shared()
async def b(): shared()
async def waived(): noisy()  # noqa: STRATO002
",
    );
    let root = dir.path();
    fs::write(root.join("test_app.py"), "from main import noisy\nasync def test_a(): noisy()\nasync def test_b(): noisy()\nasync def test_c(): noisy()\n").unwrap();
    let text = run(root, &["check"], 1);
    assert!(text.contains("1. shared"), "{text}");
    assert!(
        text.contains("clear 2 of 2 async entries and remove 2 findings"),
        "{text}"
    );
    assert!(
        text.contains("clear 0 of 1 async entry and remove 3 findings"),
        "{text}"
    );
    assert!(text.contains("3 waived"), "{text}");
    let partial = run(root, &["check", "main.py", "--no-cache"], 1);
    assert_eq!(partial, run(root, &["check", "main.py", "--cache"], 1));
    assert!(partial.contains("1. shared"));
    run(root, &["check", "--write-baseline", "accepted.json"], 0);
    let accepted = run(root, &["check", "--baseline", "accepted.json"], 0);
    assert!(!accepted.contains("Projected impact"));
}

#[test]
fn impact_mode_supports_both_formats_and_rejects_mixed_policies() {
    let dir = project(OVERLAP);
    let root = dir.path();
    assert!(!run(root, &["--help"], 0).contains("  impact "));
    assert!(run(root, &["check", "--help"], 0).contains("--impact"));
    for format in ["text", "json"] {
        let flags = [
            "--output",
            format,
            "--limit",
            "1",
            "--fix",
            "main.py:3",
            "--fix",
            "main.py:2",
        ];
        let actual = run(root, &[&["check", "--impact"][..], &flags].concat(), 0);
        if format == "json" {
            let report: Value = serde_json::from_str(&actual).unwrap();
            assert_eq!(report["plan"].as_array().unwrap().len(), 2);
            assert_eq!(report["plan"][1]["remaining"], 1);
        } else {
            assert!(actual.contains("1 finding remaining"), "{actual}");
        }
    }
    for args in [
        &["check", "--impact", "--explain-coverage"][..],
        &["check", "--impact", "--write-baseline", "debt.json"],
        &["check", "--impact", "--output", "sarif"],
        &["check", "--impact", "--limit", "0"],
        &["check", "--impact", "--max-findings", "1"],
        &["check", "--fix", "main.py:2"],
        &["check", "--limit", "3"],
    ] {
        run(root, args, 2);
    }
    assert!(!root.join("debt.json").exists());
}

#[test]
fn helper_projections_do_not_bury_a_direct_wait_behind_partial_fixes() {
    let dir = project(
        "import time, os
def a(): os.stat('a')
def b(): os.stat('b')
def c(): os.stat('c')
async def serve():
    a()
    b()
    c()
    time.sleep(1)
",
    );
    let text = run(dir.path(), &["check"], 1);
    assert!(text.contains("1. serve"), "{text}");
    assert!(text.contains("STRATO001"));
    assert_eq!(text.matches("clear 0 of 1 async entry").count(), 2);
    assert!(text.contains("3 examples from 4 candidates"));
}
