//! End-to-end reporting contracts for text, SARIF, and JSON.
use serde_json::Value;
use std::{fs, process::Command};

fn run(source: &str, config: &str, format: &str, expected_exit: i32) -> String {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("main.py"), source).unwrap();
    fs::write(root.path().join("pyproject.toml"), config).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_strato"))
        .current_dir(root.path())
        .args(["check", ".", "--output", format, "--no-cache"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(expected_exit), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn text_prints_the_chain_boundary_and_custom_help() {
    let source = "import time\nasync def handler(): helper()\ndef helper(): time.sleep(1)\n";
    let config = r#"[tool.strato.blocking]
add = [{name = "time.sleep", category = "sleep", help = "Use our scheduled timer"}]
"#;
    let text = run(source, config, "text", 1);
    assert!(text.contains("handler -> helper -> time.sleep"), "{text}");
    assert!(
        text.contains("main.py:2:22: async boundary: helper"),
        "{text}"
    );
    assert!(text.contains("Use our scheduled timer"), "{text}");
}

#[test]
fn syntax_warnings_are_visible_and_external_symbols_have_no_fake_locations() {
    let invalid = "def broken(:\n";
    let text = run(invalid, "", "text", 3);
    assert!(text.contains("Syntax error:"));
    assert!(!text.contains("No blocking issues found"));
    let sarif: Value = serde_json::from_str(&run(invalid, "", "sarif", 3)).unwrap();
    let notifications = &sarif["runs"][0]["invocations"][0]["toolExecutionNotifications"];
    assert_eq!(notifications[0]["level"], "warning");
    assert_eq!(
        notifications[0]["locations"][0]["physicalLocation"]["artifactLocation"]["uri"],
        "main.py"
    );
    let sarif: Value = serde_json::from_str(&run(
        "import time\nasync def handler(): time.sleep(1)\n",
        "",
        "sarif",
        1,
    ))
    .unwrap();
    let locations = &sarif["runs"][0]["results"][0]["codeFlows"][0]["threadFlows"][0]["locations"];
    assert_eq!(locations[1]["location"]["message"]["text"], "time.sleep");
    assert!(locations[1]["location"].get("physicalLocation").is_none());
}

#[test]
fn unicode_and_recursive_handlers_have_stable_diagnostics() {
    let source = "import time\nclass X:\n    @property\n    def data(self): time.sleep(1)\nasync def handler(数: X):\n    return 数.data\nasync def recursive(n: int):\n    time.sleep(1)\n    if n: await recursive(n - 1)\n";
    let json: Value = serde_json::from_str(&run(source, "", "json", 1)).unwrap();
    let diagnostics = json["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 2, "{json}");
    assert_eq!(diagnostics[0]["code"], "STRATO003");
    assert_eq!(diagnostics[0]["primary_location"]["column"], 14);
    assert_eq!(diagnostics[1]["code"], "STRATO001");
    assert_eq!(diagnostics[1]["primary_location"]["line"], 8);
}

#[test]
fn each_terminal_in_a_shared_property_has_a_location() {
    let src = "import time\nclass X:\n    @property\n    def data(self):\n        time.sleep(1)\n        time.sleep(2)\nasync def handler(): return X().data\n";
    let report: Value = serde_json::from_str(&run(src, "", "json", 1)).unwrap();
    let diagnostics = report["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 2);
    for (line, diagnostic) in [5, 6].into_iter().zip(diagnostics) {
        assert_eq!(diagnostic["code"], "STRATO003");
        let sites = diagnostic["related_locations"].as_array().unwrap();
        assert_eq!(sites.last().unwrap()["line"], line);
    }
}

#[test]
fn grouped_reports_expand_to_the_original_entry_paths() {
    let root = tempfile::tempdir().unwrap();
    let src = "import time\ndef work(): time.sleep(1)\nasync def alpha(): work()\nasync def beta(): work()\n";
    fs::write(root.path().join("main.py"), src).unwrap();
    let report = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_strato"))
            .current_dir(root.path())
            .args(["check", "--output", "json"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let grouped = report(&[]);
    assert_eq!(grouped["diagnostics"].as_array().unwrap().len(), 1);
    assert_eq!(grouped["diagnostics"][0]["additional_paths"], 1);
    let sarif: Value = serde_json::from_str(&run(src, "", "sarif", 1)).unwrap();
    assert_eq!(
        sarif["runs"][0]["results"][0]["properties"]["additionalPaths"],
        1
    );
    let expanded = report(&["--all-paths"]);
    assert_eq!(expanded["diagnostics"].as_array().unwrap().len(), 2);
    let text = run(src, "", "text", 1);
    assert!(text.contains("def work(): time.sleep(1)"));
    assert!(text.contains('^'));
    assert!(text.contains("--all-paths"));
    assert!(text.contains("2 findings in 1 group"), "{text}");
}

#[test]
fn intermediate_property_displays_the_waivable_boundary() {
    let src = include_str!("../../../tests/fixtures/a16_intermediate_property/main.py");
    let text = run(src, "", "text", 1);
    assert!(text.contains("main.py:12:20: error STRATO003"), "{text}");
    assert!(text.contains("main.py:16:5: async boundary"), "{text}");
}

#[test]
fn forwarder_has_an_actual_invocation_site() {
    let src = "import time\ndef invoke(f):\n    print('running')\n    f(1)\nasync def handler(): invoke(time.sleep)\n";
    let report: Value = serde_json::from_str(&run(src, "", "json", 1)).unwrap();
    let hit = &report["diagnostics"][0];
    assert_eq!(hit["code"], "STRATO002");
    assert_eq!(hit["primary_location"]["line"], 4);
    assert_eq!(hit["chain"][1]["function"], "invoke");
}

#[test]
fn verbose_reports_skipped_calls_without_polluting_json() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("main.py"), "async def handler(f): f()\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_strato"))
        .current_dir(root.path())
        .args(["check", "-v", "--output", "json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("1 unresolved call"));
    assert!(serde_json::from_slice::<Value>(&output.stdout).is_ok());
}

#[test]
fn quiet_keeps_the_ranked_shortlist_until_explicitly_expanded() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("main.py"),
        "import time
def noisy(): time.sleep(1); time.sleep(2); time.sleep(3)
def shared(): time.sleep(1)
def extra(): time.sleep(1)
async def busy(): noisy(); extra()
async def a(): shared()
async def b(): shared()
",
    )
    .unwrap();
    let check = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_strato"))
            .current_dir(root.path())
            .arg("check")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert_eq!(output.stderr, [] as [u8; 0]);
        String::from_utf8(output.stdout).unwrap()
    };
    let normal = check(&[]);
    let quiet = check(&["-q", "-vv"]);
    let headers = |text: &str| {
        text.lines()
            .filter(|line| line.contains("error STRATO"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert_eq!(headers(&quiet), headers(&normal));
    assert!(quiet.lines().count() < normal.lines().count(), "{quiet}");
    assert!(quiet.contains("shared -> time.sleep"), "{quiet}");
    assert!(quiet.contains("--details"), "{quiet}");
    assert!(!quiet.contains("priority:"), "{quiet}");
    assert_eq!(
        check(&["-q", "--details"]).matches("error STRATO").count(),
        5
    );
    assert_eq!(
        check(&["-q", "--all-paths"])
            .matches("error STRATO")
            .count(),
        6
    );
    for format in ["json", "sarif"] {
        assert_eq!(
            check(&["--output", format]),
            check(&["--output", format, "-q"])
        );
    }
}

#[test]
fn quiet_preserves_analysis_failures_and_limits_warnings() {
    let root = tempfile::tempdir().unwrap();
    let check = |args: &[&str], expected| {
        let output = Command::new(env!("CARGO_BIN_EXE_strato"))
            .current_dir(root.path())
            .args(["check", "--quiet", "--strict"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(expected), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    fs::write(root.path().join("main.py"), "pass\n").unwrap();
    assert_eq!(check(&[], 0), "");
    fs::write(
        root.path().join("main.py"),
        "import missing_a\nimport missing_b\nimport missing_c\nimport missing_d\n",
    )
    .unwrap();
    let quiet = check(&[], 1);
    assert!(quiet.contains("Analysis failed:"), "{quiet}");
    assert_eq!(quiet.matches("warning: ").count(), 3, "{quiet}");
    assert!(quiet.contains("1 more warning"), "{quiet}");
    assert_eq!(check(&["--details"], 1).matches("warning: ").count(), 4);
}

#[test]
fn sibling_stub_origins_are_portable_and_respect_aliases() {
    let root = tempfile::tempdir().unwrap();
    let app = root.path().join("app");
    let stubs = root.path().join("types");
    fs::create_dir(&app).unwrap();
    fs::create_dir(&stubs).unwrap();
    fs::write(
        app.join("pyproject.toml"),
        "[tool.strato]\nstub_paths=['../types']\n",
    )
    .unwrap();
    fs::write(
        app.join("main.py"),
        "import client\nasync def handler(): client.read()\n",
    )
    .unwrap();
    fs::write(
        stubs.join("client.pyi"),
        "from strato import blocking as slow\n@slow\ndef read() -> None: ...\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_strato"))
        .current_dir(&app)
        .args(["check", "--output", "json"])
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        report["diagnostics"][0]["related_locations"][1]["file"],
        "../types/client.pyi"
    );
}

#[test]
fn mixed_origins_rank_application_work_and_keep_full_counts() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("app.py"),
        "import time\ndef shared():\n    time.sleep(1)\n    time.sleep(2)\nasync def serve(): shared()\n").unwrap();
    fs::write(root.path().join("test_app.py"),
        "import time\nfrom app import shared\nasync def test_a(): shared()\nasync def test_b(): shared()\nasync def test_only(): time.sleep(3)\n").unwrap();
    let check = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_strato"))
            .current_dir(root.path())
            .arg("check")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        String::from_utf8(output.stdout).unwrap()
    };
    let json: Value = serde_json::from_str(&check(&["--output", "json"])).unwrap();
    let expanded: Value =
        serde_json::from_str(&check(&["--output", "json", "--all-paths"])).unwrap();
    let summary = &json["summary"];
    assert_eq!(summary, &expanded["summary"]);
    assert_eq!(summary["paths"], 7);
    assert_eq!(summary["sites"], 3);
    assert_eq!(summary["origins"]["test"]["paths"], 5);
    assert_eq!(summary["origins"]["application"]["sites"], 2);
    let first = &summary["candidates"][0];
    assert_eq!(first["sites"], 2);
    assert_eq!(first["paths"], 6);
    assert_eq!(first["application_paths"], 2);
    assert_eq!(first["category"], "sleep");
    let text = check(&[]);
    assert!(text.contains("2 application / 6 paths total"), "{text}");
    assert!(!text.contains("test_only"), "{text}");
    assert!(check(&["--details"]).contains("test_only"));
    assert_eq!(check(&["--all-paths"]).matches("error STRATO").count(), 7);
}

#[test]
fn equal_context_prefers_external_waits_to_frequent_metadata_checks() {
    let source = "import os, time\ndef exists(): os.stat('.')\nasync def serve():\n    exists()\n    exists()\n    time.sleep(1)\n";
    let report: Value = serde_json::from_str(&run(source, "", "json", 1)).unwrap();
    let candidates = &report["summary"]["candidates"];
    assert_eq!(candidates[0]["category"], "sleep");
    assert_eq!(candidates[1]["paths"], 2);
}

#[test]
fn a_guard_can_be_proven_unresolved_or_impossible_without_changing_severity() {
    let source = r"import time
def pause(flag):
    if flag:
        time.sleep(1)
async def run(option):
    pause(True)
    pause(False)
    pause(option)
    if external():
        time.sleep(2)
";
    let json: Value = serde_json::from_str(&run(source, "", "json", 1)).unwrap();
    assert_eq!(json["summary"]["paths"], 3);
    let rows = json["diagnostics"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    for row in rows {
        let line = row["intervention_location"]["line"].as_u64().unwrap();
        let expected = match line {
            6 => "high",
            8 | 10 => "conditional",
            _ => panic!("Unexpected path at {line}"),
        };
        assert_eq!(row["confidence"]["level"], expected);
        assert_eq!(row["severity"], "error");
    }
    let sarif: Value = serde_json::from_str(&run(source, "", "sarif", 1)).unwrap();
    assert!(
        sarif["runs"][0]["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["properties"]["confidence"]["level"] == "conditional")
    );
}

#[test]
fn group_synchronous_descendants_into_one_review_and_demote_cached_work() {
    let source = r"
import functools
import time
def read():
    return open('x')
def bundle():
    read()
    time.sleep(1)
@functools.lru_cache()
def cached():
    time.sleep(2)
async def run():
    cached()
    bundle()
";
    let json: Value = serde_json::from_str(&run(source, "", "json", 1)).unwrap();
    let candidates = json["summary"]["candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 2);
    assert_eq!(candidates[0]["function"], "bundle");
    assert_eq!(candidates[0]["entry"]["function"], "run");
    assert_eq!(
        candidates[0]["categories"],
        serde_json::json!(["sleep", "file-io"])
    );
    assert_eq!(candidates[0]["sites"], 2);
    assert_eq!(candidates[1]["context"]["cached"], true);
    assert_eq!(candidates[1]["confidence"]["level"], "conditional");
    assert_eq!(json["coverage"]["findings"], 3);
}

#[test]
fn framework_suggestions_apply_to_the_representative_operation() {
    let source = r#"
from fastapi import FastAPI
from sqlalchemy.orm import Session
app = FastAPI()
@app.get("/preview")
async def preview():
    return open('preview')
@app.get("/count")
async def count(session: Session):
    return session.execute("SELECT 1")
"#;
    let text = run(source, "", "text", 1);
    assert!(text.contains("run_in_threadpool"), "{text}");
    assert!(text.contains("synchronous session in one worker"), "{text}");
    assert!(text.contains("confidence: high"), "{text}");
}

#[test]
fn a_shared_leaf_has_the_same_fix_in_grouped_and_expanded_reports() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("main.py"),
        include_str!("../../../tests/fixtures/a55_shortest_path_tiebreak/main.py"),
    )
    .unwrap();
    let check = |flags: &[&str]| {
        let result = Command::new(env!("CARGO_BIN_EXE_strato"))
            .current_dir(root.path())
            .args(["check", "--output", "json"])
            .args(flags)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1));
        serde_json::from_slice::<Value>(&result.stdout).unwrap()
    };
    let grouped = check(&[]);
    assert_eq!(grouped["summary"], check(&["--all-paths"])["summary"]);
    let shared = grouped["summary"]["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["function"] == "helper")
        .unwrap();
    assert_eq!(shared["paths"], 3);
}
