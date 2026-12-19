//! Exercise diff using reports produced by the same binary, including failed gates.
use std::{fs, path::Path, process::Command};

use serde_json::{Value, json};
use tempfile::TempDir;

const BASE: &str = "import time
def block(): time.sleep(1)
async def shared(): block()
async def first(): await shared()
";

fn project() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("pyproject.toml"), "[tool.strato]\n").unwrap();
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

fn check(root: &Path, name: &str, source: &str, extra: &[&str], exit: i32) -> Value {
    fs::write(root.join("main.py"), source).unwrap();
    let args = [
        &["check", ".", "--output", "json", "--all-paths"][..],
        extra,
    ]
    .concat();
    let output = run(root, &args, exit);
    fs::write(root.join(name), &output).unwrap();
    serde_json::from_str(&output).unwrap()
}

const DIFF: &[&str] = &["diff", "base.json", "head.json"];

fn diff(root: &Path, exit: i32) -> Value {
    let output = run(root, &[DIFF, &["--output", "json"]].concat(), exit);
    let diff: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(diff["exit_code"], exit);
    assert_eq!(diff["version"], "1.0");
    diff
}

#[test]
fn a_new_async_entry_sharing_an_existing_intervention_fails_the_gate() {
    let dir = project();
    let root = dir.path();
    let base = check(root, "base.json", BASE, &[], 1);
    let head = format!("\n{BASE}async def second(): await shared()\n");
    check(
        root,
        "head.json",
        &head,
        &[
            "--severity",
            "warning",
            "--intervention-strategy",
            "async-boundary",
        ],
        0,
    );
    let delta = diff(root, 1);
    assert_eq!(delta["unchanged"], 1);
    assert_eq!(delta["no_longer_observed"], json!([]));
    assert_eq!(delta["coverage_losses"], json!([]));
    let new = delta["new_exposures"].as_array().unwrap();
    assert_eq!(new.len(), 1);
    assert_eq!(new[0]["entry"]["function"], "second");
    assert_eq!(new[0]["fingerprint"], base["diagnostics"][0]["fingerprint"]);
    assert_eq!(new[0]["existing_terminal"], true);
    assert_eq!(new[0]["change"], "new_entry");
    assert_eq!(new[0]["chain"][1]["function"], "shared");
    assert_eq!(new[0]["chain"][1]["line"], 4);
    assert_eq!(new[0]["intervention_location"]["line"], 4);
    let text = run(root, DIFF, 1);
    assert!(text.contains("second -> time.sleep"), "{text}");
    assert!(text.contains("second -> shared ->"), "{text}");
    assert!(
        text.contains("new caller at an existing boundary"),
        "{text}"
    );
    assert!(text.contains("existing blocking site main.py:3"), "{text}");
    assert!(text.contains("Async boundary at main.py:4"), "{text}");
}

#[test]
fn repeated_interventions_and_new_terminals_are_distinct_and_stable() {
    let dir = project();
    let root = dir.path();
    check(root, "base.json", BASE, &[], 1);
    let head = BASE.replace(
        "shared(): block()",
        "shared(): block(); block(); time.sleep(2)",
    );
    let mut scan = check(root, "head.json", &head, &[], 1);
    let delta = diff(root, 1);
    assert_eq!(delta["unchanged"], 1);
    let new = delta["new_exposures"].as_array().unwrap();
    assert_eq!(new.len(), 2);
    assert!(
        new.iter()
            .any(|d| d["existing_terminal"] == true && d["change"] == "new_intervention")
    );
    assert!(
        new.iter()
            .any(|d| d["existing_terminal"] == false && d["change"] == "new_terminal")
    );
    let text = run(root, DIFF, 1);
    assert!(
        text.contains("new async boundary, existing blocking site"),
        "{text}"
    );
    assert!(text.contains("new blocking site"), "{text}");
    scan["diagnostics"].as_array_mut().unwrap().reverse();
    fs::write(root.join("head.json"), scan.to_string()).unwrap();
    assert_eq!(diff(root, 1), delta);
    check(root, "head.json", &format!("\n\n{BASE}"), &["--cache"], 1);
    assert_eq!(diff(root, 0)["unchanged"], 1);
}

#[test]
fn group_by_entry_site_and_change_showing_a_shortest_chain() {
    let dir = project();
    let root = dir.path();
    check(root, "base.json", BASE, &[], 1);
    let head = format!(
        "{BASE}def indirectly(): block()
async def second():
    await shared()
    indirectly()
    block()
async def third(): block()
"
    );
    let mut scan = check(root, "head.json", &head, &[], 1);
    let delta = diff(root, 1);
    let rows = delta["new_exposures"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    for row in rows {
        let original = scan["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["fingerprint"] == row["fingerprint"] && d["chain"][0] == row["entry"])
            .unwrap();
        assert_eq!(row["chain"], original["chain"]);
    }
    let text = run(root, DIFF, 1);
    assert!(text.starts_with("4 new exposures, 1 unchanged"), "{text}");
    // Two changes in second, one in third. Only the two newly added
    // boundaries in second collapse into a single group.
    assert_eq!(text.matches("second -> time.sleep (").count(), 2, "{text}");
    assert_eq!(text.matches("third -> time.sleep (").count(), 1, "{text}");
    assert!(text.contains("2 paths"), "{text}");
    assert!(text.contains("Async boundary at main.py:9:"), "{text}");
    assert!(!text.contains("indirectly"), "{text}");
    scan["diagnostics"].as_array_mut().unwrap().reverse();
    fs::write(root.join("head.json"), scan.to_string()).unwrap();
    assert_eq!(run(root, DIFF, 1), text);
    assert_eq!(diff(root, 1), delta);
}

#[test]
fn coverage_losses_are_separate_from_exposure_changes() {
    let dir = project();
    let root = dir.path();
    let helper = root.join("helper.py");
    fs::write(&helper, "pass\n").unwrap();
    check(root, "base.json", BASE, &[], 1);
    fs::write(&helper, "import missing_pkg\nasync def f(fn): fn()\n").unwrap();
    check(root, "head.json", "async def broken(:\n", &["--strict"], 1);
    let delta = diff(root, 0);
    assert_eq!(delta["new_exposures"], json!([]));
    assert_eq!(delta["no_longer_observed"][0]["entry"]["function"], "first");
    let losses = delta["coverage_losses"].as_array().unwrap();
    for kind in ["failed_source", "unresolved_import", "unresolved_calls"] {
        assert!(losses.iter().any(|l| l["kind"] == kind), "{losses:?}");
    }
    let text = run(root, DIFF, 0);
    assert!(text.contains("no longer observed"), "{text}");
    assert!(text.contains("Coverage losses"), "{text}");
    assert!(!text.contains("fixed"));
    assert_eq!(delta["fail_on_coverage_loss"], false);
    let gate = [DIFF, &["--fail-on-coverage-loss"]].concat();
    let gated = run(root, &gate, 1);
    assert!(gated.contains("Coverage losses (failed policy)"), "{gated}");
    let gated = run(root, &[&gate[..], &["--output", "json"]].concat(), 1);
    let gated: Value = serde_json::from_str(&gated).unwrap();
    assert_eq!(gated["fail_on_coverage_loss"], true);
    assert_eq!(gated["exit_code"], 1);
    assert_eq!(gated["coverage_losses"], delta["coverage_losses"]);
    assert_eq!(gated["no_longer_observed"], delta["no_longer_observed"]);
    // Pre-existing gaps do not fail a no-change review.
    run(
        root,
        &["diff", "head.json", "head.json", "--fail-on-coverage-loss"],
        0,
    );
    fs::remove_file(helper).unwrap();
    check(root, "head.json", "async def broken(:\n", &[], 3);
    assert!(run(root, DIFF, 2).contains("no usable analysis"));
}

#[test]
fn refuses_grouped_suppressed_partial_and_incompatible_inputs() {
    let dir = project();
    let root = dir.path();
    check(root, "base.json", BASE, &[], 1);
    let path = root.join("head.json");
    let grouped = run(root, &["check", "--output", "json"], 1);
    fs::write(&path, grouped).unwrap();
    assert!(run(root, DIFF, 2).contains("--all-paths"));
    check(root, "head.json", BASE, &["--selected-only"], 1);
    assert!(run(root, DIFF, 2).contains("full project"));
    let partial = run(
        root,
        &["check", "main.py", "--output", "json", "--all-paths"],
        1,
    );
    fs::write(&path, partial).unwrap();
    assert!(run(root, DIFF, 2).contains("full project"));
    check(root, "head.json", BASE, &["--public-api"], 1);
    assert!(run(root, DIFF, 2).contains("incompatible reports"));
    check(root, "head.json", BASE, &["--python-version", "3.11"], 1);
    assert!(run(root, DIFF, 2).contains("Python target"));
    let waived = BASE.replace(
        "block(): time.sleep(1)",
        "block(): time.sleep(1)  # noqa: STRATO002",
    );
    check(root, "head.json", &waived, &[], 0);
    assert!(run(root, DIFF, 2).contains("waivers"));
    fs::write(root.join("empty.json"), r#"{"version":1,"findings":{}}"#).unwrap();
    check(root, "head.json", BASE, &["--baseline", "empty.json"], 1);
    assert!(run(root, DIFF, 2).contains("baseline"));
    fs::write(
        root.join("pyproject.toml"),
        "[tool.strato]\nexclude=['tests/**']\n",
    )
    .unwrap();
    check(root, "head.json", BASE, &[], 1);
    assert!(run(root, DIFF, 2).contains("configuration"));
}

#[test]
fn malformed_reports_are_errors_even_if_the_other_report_is_usable() {
    let dir = project();
    let root = dir.path();
    let valid = check(root, "base.json", BASE, &[], 1);
    let path = root.join("head.json");
    for (pointer, corrupt) in [
        ("/version", json!("99")),
        ("/scan", Value::Null),
        ("/coverage/findings", json!(0)),
        ("/diagnostics/0/fingerprint", json!("bad")),
        ("/diagnostics/0/chain", json!([])),
        ("/diagnostics/0/chain/0/is_async", json!(false)),
        ("/diagnostics/0/chain/0/file", Value::Null),
    ] {
        let mut damaged = valid.clone();
        *damaged.pointer_mut(pointer).unwrap() = corrupt;
        fs::write(&path, damaged.to_string()).unwrap();
        assert!(run(root, DIFF, 2).contains("head.json"));
    }
    fs::write(&path, "{").unwrap();
    assert!(run(root, DIFF, 2).contains("head.json"));
    fs::remove_file(path).unwrap();
    assert!(run(root, DIFF, 2).contains("head.json"));
}
