//! Exercise comparisons on real Git snapshots, including failed gates.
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
    git(dir.path(), &["init", "-q", "-b", "main"]);
    dir
}

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn commit(root: &Path) {
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "snapshot"]);
}

fn run(root: &Path, args: &[&str], exit: i32) -> String {
    let result = Command::new(env!("CARGO_BIN_EXE_strato"))
        .env_remove("CI")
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
    if name == "base" {
        commit(root);
    }
    serde_json::from_str(&output).unwrap()
}

const DIFF: &[&str] = &["diff"];

fn diff(root: &Path, exit: i32) -> Value {
    let output = run(root, &[DIFF, &["--output", "json"]].concat(), exit);
    let diff: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(diff["exit_code"], exit);
    assert_eq!(diff["version"], "2.0");
    diff
}

#[test]
fn a_new_async_entry_sharing_an_existing_intervention_fails_the_gate() {
    let dir = project();
    let root = dir.path();
    let base = check(root, "base", BASE, &[], 1);
    let head = format!("\n{BASE}async def second(): await shared()\n");
    check(root, "head", &head, &["--severity", "warning"], 0);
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
    check(root, "base", BASE, &[], 1);
    let head = BASE.replace(
        "shared(): block()",
        "shared(): block(); block(); time.sleep(2)",
    );
    check(root, "head", &head, &[], 1);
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

    assert_eq!(diff(root, 1), delta);
    check(root, "head", &format!("\n\n{BASE}"), &[], 1);
    assert_eq!(diff(root, 0)["unchanged"], 1);
}

#[test]
fn group_by_entry_site_and_change_showing_a_shortest_chain() {
    let dir = project();
    let root = dir.path();
    check(root, "base", BASE, &[], 1);
    let head = format!(
        "{BASE}def indirectly(): block()
async def second():
    await shared()
    indirectly()
    block()
async def third(): block()
"
    );
    let scan = check(root, "head", &head, &[], 1);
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
    assert!(
        text.contains("3 regressions, 0 advisory, 1 unchanged"),
        "{text}"
    );
    // Two changes in second, one in third. Only the two newly added
    // boundaries in second collapse into a single group.
    assert_eq!(text.matches("second -> time.sleep (").count(), 2, "{text}");
    assert_eq!(text.matches("third -> time.sleep (").count(), 1, "{text}");
    assert!(text.contains("2 paths"), "{text}");
    assert!(text.contains("Async boundary at main.py:9:"), "{text}");
    assert!(!text.contains("indirectly"), "{text}");

    assert_eq!(run(root, DIFF, 1), text);
    assert_eq!(diff(root, 1), delta);
}

#[test]
fn coverage_losses_are_separate_from_exposure_changes() {
    let dir = project();
    let root = dir.path();
    let helper = root.join("helper.py");
    fs::write(&helper, "pass\n").unwrap();
    check(root, "base", BASE, &[], 1);
    fs::write(&helper, "import missing_pkg\nasync def f(fn): fn()\n").unwrap();
    check(root, "head", "async def broken(:\n", &["--strict"], 1);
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
    commit(root);
    run(root, &["diff", "--fail-on-coverage-loss"], 0);
    fs::remove_file(helper).unwrap();
    check(root, "head", "async def broken(:\n", &[], 3);
    assert!(run(root, DIFF, 2).contains("no usable analysis"));
}

#[test]
fn unsuppressed_paths_and_incompatible_policy() {
    let dir = project();
    let root = dir.path();
    check(root, "base", BASE, &[], 1);
    let text = BASE.replace("time.sleep(1)", "time.sleep(1)  # noqa: STRATO002");
    fs::write(
        root.join("main.py"),
        format!("{text}async def extra(): await shared()\n"),
    )
    .unwrap();
    let config = root.join("pyproject.toml");
    fs::write(
        &config,
        "[tool.strato]\nbaseline='absent.json'\ncache_enabled=true\n",
    )
    .unwrap();
    let delta = diff(root, 1);
    assert_eq!(delta["unchanged"], 1);
    assert_eq!(delta["new_exposures"][0]["entry"]["function"], "extra");
    assert!(!root.join(".strato_cache").exists());
    for (setting, msg) in [
        ("exclude=['tests/**']", "configuration"),
        ("python_version='3.11'", "Python target"),
        ("diff.fail_on_coverage_loss=5", "boolean"),
        ("stub_paths=['../escape']", "inside the Git snapshot"),
    ] {
        fs::write(&config, format!("[tool.strato]\n{setting}\n")).unwrap();
        assert!(run(root, DIFF, 2).contains(msg));
    }
}

#[test]
fn invalid_inputs_are_comparison_errors() {
    let dir = project();
    let root = dir.path();
    assert!(run(root, DIFF, 2).contains("HEAD"));
    check(root, "base", BASE, &[], 1);
    for args in [
        &["diff", "base.json", "head.json"][..],
        &["diff", "main", "--staged"],
        &["diff", "missing"],
        &["diff", "HEAD..main"],
        &["diff", "main..."],
        &["diff", "--only-new"],
    ] {
        run(root, args, 2);
    }
    fs::remove_file(root.join("main.py")).unwrap();
    run(root, DIFF, 2);
}

#[test]
fn annotations_can_reveal_an_existing_direct_call_but_other_callers_still_count() {
    let dir = project();
    let root = dir.path();
    let untyped = "from pathlib import Path\nasync def info(p): return p.exists()\n";
    check(root, "base", untyped, &[], 0);
    let typed = untyped.replace("(p)", "(p: Path)");
    check(root, "head", &format!("\n{typed}"), &[], 1);
    let relaxed = diff(root, 0);
    assert_eq!(relaxed["new_exposures"][0]["attribution"], "newly_resolved");

    assert_eq!(relaxed["new_exposures"][0]["gated"], false);
    assert_eq!(relaxed["gated_exposures"], 0);
    let text = run(root, DIFF, 0);
    assert!(
        text.contains("newly resolved") && text.contains("(advisory)"),
        "{text}"
    );

    check(
        root,
        "head",
        &format!("{typed}async def other(): await info(Path('.'))\n"),
        &[],
        1,
    );
    let delta = diff(root, 1);
    assert_eq!(delta["new_exposures"][0]["attribution"], "new_exposure");
    assert_eq!(delta["new_exposures"][0]["entry"]["function"], "other");

    // Two calls to p.exists cannot be paired with confidence.
    check(
        root,
        "head",
        &typed.replace("return p.exists()", "p.exists(); return p.exists()"),
        &[],
        1,
    );
    assert_eq!(diff(root, 1)["gated_exposures"], 2);
}

#[test]
fn one_to_one_helper_moves_are_distinct_from_new_routes() {
    let dir = project();
    let root = dir.path();
    check(root, "base", BASE, &[], 1);
    let extracted = BASE.replace(
        "shared(): block()",
        "shared(): helper()\ndef helper(): block()",
    );
    check(root, "head", &extracted, &[], 1);
    let moved = diff(root, 0);
    assert_eq!(moved["new_exposures"][0]["attribution"], "boundary_changed");
    assert_eq!(moved["new_exposures"][0]["previous_location"]["line"], 3);
    assert_eq!(moved["no_longer_observed"].as_array().unwrap().len(), 1);

    check(root, "head", &BASE.replace("block()", "renamed()"), &[], 1);
    assert_eq!(
        diff(root, 0)["new_exposures"][0]["attribution"],
        "possible_refactor"
    );
    check(
        root,
        "head",
        &BASE
            .replace("block()", "renamed()")
            .replace("sleep(1)", "sleep(60)"),
        &[],
        1,
    );
    assert_eq!(diff(root, 1)["gated_exposures"], 1);

    let ambiguous = extracted.replace("shared(): helper()", "shared(): helper(); helper()");
    check(root, "head", &ambiguous, &[], 1);
    assert_eq!(diff(root, 1)["gated_exposures"], 2);

    check(
        root,
        "head",
        &format!("{extracted}def f(callback): callback()\n"),
        &[],
        1,
    );
    run(root, &[DIFF, &["--fail-on-coverage-loss"]].concat(), 1);
}

#[test]
fn a_shared_feature_groups_callers_boundary_slots_and_terminal_operations() {
    let dir = project();
    let root = dir.path();
    let base = "import time\ndef parse(p):\n    time.sleep(1)\n    open(p)\nasync def known(p): parse(p)\n";
    check(root, "base", base, &[], 1);
    let head = format!(
        "{base}async def feature(a, b):\n    parse(a)\n    parse(b)\nasync def send(a,b): await feature(a,b)\nasync def reply(a,b): await feature(a,b)\n"
    );
    check(root, "head", &head, &[], 1);
    let delta = diff(root, 1);
    let groups = delta["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 1, "{groups:?}");
    assert_eq!(groups[0]["owner"]["function"], "feature");
    assert_eq!(groups[0]["paths"], 8);
    assert_eq!(delta["gated_exposures"], 8);
    for key in ["entries", "interventions", "terminals", "targets"] {
        assert_eq!(groups[0][key].as_array().unwrap().len(), 2, "{key}");
    }
}

#[test]
fn index_and_working_tree_are_independent_and_read_only() {
    let dir = project();
    let root = dir.path();
    fs::write(root.join(".gitignore"), "ignored.py\n").unwrap();
    check(root, "base", BASE, &[], 1);
    let staged = format!("{BASE}async def retry(): await shared()\n");
    let work = format!("{staged}async def preview(): await shared()\n");
    fs::write(root.join("main.py"), &staged).unwrap();
    git(root, &["add", "main.py"]);
    fs::write(root.join("main.py"), &work).unwrap();
    for file in ["new job.py", "ignored.py"] {
        fs::write(
            root.join(file),
            "import time\nasync def bulk(): time.sleep(1)\n",
        )
        .unwrap();
    }
    let status = git(root, &["status", "--porcelain"]);
    let index: Value =
        serde_json::from_str(&run(root, &["diff", "--staged", "--output", "json"], 1)).unwrap();
    assert_eq!(index["gated_exposures"], 1);
    assert_eq!(index["groups"][0]["location"]["line"], 5);
    assert_eq!(diff(root, 1)["gated_exposures"], 3);
    run(root, &["diff", "HEAD...HEAD"], 0);
    assert_eq!(status, git(root, &["status", "--porcelain"]));
    assert_eq!(git(root, &["show", ":main.py"]), staged.trim());
    assert_eq!(fs::read_to_string(root.join("main.py")).unwrap(), work);
}

#[test]
fn compares_from_fork_point_and_excludes_dirty_files_for_ranges() {
    let dir = project();
    let root = dir.path();
    check(root, "base", BASE, &[], 1);
    let fork = git(root, &["rev-parse", "HEAD"]);
    fs::write(root.join("main.py"), BASE.replace("time.sleep(1)", "pass")).unwrap();
    commit(root);
    git(root, &["switch", "-qc", "pr", &fork]);
    fs::write(
        root.join("main.py"),
        format!("{BASE}async def retry(): await shared()\n"),
    )
    .unwrap();
    commit(root);
    fs::write(
        root.join("dirty.py"),
        "import time\nasync def job(): time.sleep(1)\n",
    )
    .unwrap();
    for (range, expected) in [("main...HEAD", 1), ("main", 2)] {
        let result: Value =
            serde_json::from_str(&run(root, &["diff", range, "--output", "json"], 1)).unwrap();
        assert_eq!(result["base"], fork);
        assert_eq!(result["unchanged"], 1);
        assert_eq!(result["gated_exposures"], expected);
    }
}

#[test]
fn changed_helper_and_escaped_workflow_annotation_in_service() {
    let dir = project();
    let root = dir.path();
    let service = root.join("services/catalog");
    fs::create_dir_all(&service).unwrap();
    let path = service.join("db.py");
    fs::write(&path, "import time\ndef save(): pass\n").unwrap();
    fs::write(
        service.join("worker.py"),
        "from db import save\nasync def ingest(): save()\n",
    )
    .unwrap();
    fs::write(root.join("other.py"), "pass\n").unwrap();
    commit(root);
    fs::write(
        &path,
        "import time\ndef save():\n    time.sleep(1)\n    time.sleep(2)\n",
    )
    .unwrap();
    fs::write(root.join("other.py"), BASE).unwrap();
    let result = diff(&service, 1);
    assert_eq!(result["regressions"], 1);
    assert_eq!(result["gated_exposures"], 2);
    let group = &result["groups"][0];
    assert_eq!(group["location"]["file"], "db.py");
    assert_eq!(group["location"]["line"], 3);
    assert_eq!(group["changed_line"], true);
    let summary = root.join("summary.md");
    for (advisory, kind) in [("true", "warning"), ("false", "error")] {
        let output = Command::new(env!("CARGO_BIN_EXE_strato"))
            .current_dir(&service)
            .env_remove("CI")
            .env("STRATO_ADVISORY", advisory)
            .env("GITHUB_STEP_SUMMARY", &summary)
            .args(["diff", "--output", "github"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        let log = String::from_utf8(output.stdout).unwrap();
        assert!(
            log.contains(&format!("::{kind} file=services/catalog/db.py,line=3,")),
            "{log}"
        );
        assert!(log.contains("time.sleep"));
    }
    let body = fs::read_to_string(summary).unwrap();
    assert!(body.contains("1 regression") && body.contains("strato diff"));
}

#[test]
fn deleted_sources_and_configured_coverage_gate() {
    let dir = project();
    let root = dir.path();
    fs::write(root.join("gone.py"), "pass\n").unwrap();
    check(root, "base", BASE, &[], 1);
    fs::remove_file(root.join("gone.py")).unwrap();
    assert_eq!(
        diff(root, 0)["coverage_losses"][0]["kind"],
        "missing_source"
    );
    fs::write(
        root.join("pyproject.toml"),
        "[tool.strato.diff]\nfail_on_coverage_loss=true\n",
    )
    .unwrap();
    assert_eq!(diff(root, 1)["fail_on_coverage_loss"], true);
}

#[test]
fn ci_never_passes_a_missing_range_or_shallow_history() {
    let dir = project();
    let root = dir.path();
    check(root, "base", BASE, &[], 1);
    let base = git(root, &["rev-parse", "HEAD"]);
    fs::write(
        root.join("main.py"),
        format!("{BASE}async def extra(): await shared()\n"),
    )
    .unwrap();
    commit(root);
    let result = Command::new(env!("CARGO_BIN_EXE_strato"))
        .current_dir(root)
        .env("CI", "true")
        .arg("diff")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&result.stderr).contains("BASE...HEAD"));
    let clone = tempfile::tempdir().unwrap();
    git(
        root,
        &[
            "clone",
            "--no-local",
            "-q",
            "--depth",
            "1",
            ".",
            clone.path().to_str().unwrap(),
        ],
    );
    assert!(run(clone.path(), &["diff", &format!("{base}...HEAD")], 2).contains("fetch-depth"));
}

#[test]
fn annotation_properties_cannot_inject_commands() {
    let dir = project();
    let root = dir.path();
    check(root, "base", BASE, &[], 1);
    fs::write(
        root.join("comma,percent%.py"),
        "import time\nasync def job(): time.sleep(1)\n",
    )
    .unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_strato"))
        .current_dir(root)
        .env_remove("CI")
        .env_remove("GITHUB_STEP_SUMMARY")
        .args(["diff", "--output", "github"])
        .output()
        .unwrap();
    let log = String::from_utf8(result.stdout).unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert!(log.contains("file=comma%2Cpercent%25.py"), "{log}");
    assert_eq!(log.lines().filter(|s| s.starts_with("::")).count(), 1);
}

#[test]
fn an_unmerged_index_fails_instead_of_scanning_conflict_markers() {
    let dir = project();
    let root = dir.path();
    check(root, "base", BASE, &[], 1);
    git(root, &["switch", "-qc", "feature"]);
    fs::write(root.join("main.py"), "pass\n").unwrap();
    commit(root);
    git(root, &["switch", "-q", "main"]);
    fs::write(root.join("main.py"), "print(1)\n").unwrap();
    commit(root);
    let result = Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "user.email=test@example.com",
            "-c",
            "user.name=Test",
            "merge",
            "--no-commit",
            "feature",
        ])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1));
    for args in [&["diff"][..], &["diff", "--staged"]] {
        assert!(run(root, args, 2).contains("index conflicts"));
    }
}

#[test]
fn removing_receiver_evidence_loses_coverage_while_a_safe_type_does_not() {
    let dir = project();
    let root = dir.path();
    fs::write(
        root.join("pyproject.toml"),
        "[tool.strato.diff]\nfail_on_coverage_loss=true\n",
    )
    .unwrap();
    let source = |sample: &str| format!("{sample}\nasync def deferred(): return log_status\n");
    let base = source(include_str!(
        "../../../tests/fixtures/a57_implicit_typed/main.py"
    ));
    let unknown = source(include_str!(
        "../../../tests/fixtures/a56_implicit_unknown/main.py"
    ));
    let safe = source(include_str!(
        "../../../tests/fixtures/a58_implicit_safe/main.py"
    ));
    assert_eq!(
        check(root, "base", &base, &[], 1)["diagnostics"][0]["code"],
        "STRATO004"
    );
    let head = check(root, "head", &unknown, &[], 0);
    assert_eq!(head["diagnostics"], json!([]));
    assert_eq!(
        head["coverage"]["unresolved_sites"]["main.py"][0]["implicit_operation"],
        "__str__"
    );
    let loss = diff(root, 1);
    assert_eq!(diff(root, 1), loss);
    assert_eq!(loss["new_exposures"], json!([]));
    assert_eq!(
        loss["no_longer_observed"][0]["entry"]["function"],
        "log_status"
    );
    assert_eq!(
        loss["coverage_losses"],
        json!([{"file":"main.py","kind":"unresolved_calls","detail":"1 additional unresolved call"}])
    );
    check(root, "head", &safe, &["--strict"], 0);
    let resolved = diff(root, 0);
    assert_eq!(resolved["coverage_losses"], json!([]));
    assert_eq!(resolved["no_longer_observed"], loss["no_longer_observed"]);
}
