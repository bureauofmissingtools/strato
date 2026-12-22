#![allow(missing_docs)]
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn project(source: &str) -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("pyproject.toml"), "[tool.strato]\n").unwrap();
    fs::write(temp.path().join("app.py"), source).unwrap();
    temp
}

fn check(root: &Path, args: &[&str], status: i32) -> Value {
    let mut command = Command::new(env!("CARGO_BIN_EXE_strato"));
    command.current_dir(root).arg("check").args(args);
    if !args.contains(&"--output") {
        command.args(["--output", "json"]);
    }
    let output = command.output().unwrap();
    assert_eq!(output.status.code(), Some(status), "{args:?}: {output:?}");
    if status == 2 {
        assert_ne!(output.stderr, [] as [u8; 0]);
        return Value::Null;
    }
    serde_json::from_slice(&output.stdout).unwrap()
}

const SOURCE: &str = "import time\ndef load(): time.sleep(1)\nasync def run():\n    load()\n";

#[test]
fn baseline_filters_before_grouping_and_is_stable_across_edits() {
    let temp = project(SOURCE);
    let root = temp.path();
    let before = check(root, &[".", "--write-baseline", "old.json"], 0);
    assert!(!root.join(".strato_cache").exists());
    fs::write(
        root.join("app.py"),
        format!("# comment\n{SOURCE}    load()\n"),
    )
    .unwrap();
    let after = check(root, &[".", "--baseline", "old.json"], 1);
    assert_eq!(after["coverage"]["baselined"], 1);
    assert_eq!(after["coverage"]["findings"], 1);
    assert_eq!(after["diagnostics"][0]["intervention_location"]["line"], 6);
    assert_eq!(
        before["diagnostics"][0]["terminal_fingerprint"],
        after["diagnostics"][0]["terminal_fingerprint"]
    );
    check(root, &[".", "--write-baseline", "old.json"], 0);
    let clean = check(root, &[".", "--baseline", "old.json", "--all-paths"], 0);
    assert_eq!(clean["coverage"]["baselined"], 2);
    check(root, &[".", "--write-baseline", "app.py"], 2);
    assert!(
        fs::read_to_string(root.join("app.py"))
            .unwrap()
            .contains(SOURCE)
    );
}

#[test]
fn waivers_are_local_expiring_and_require_comment_tokens() {
    let temp = project(
        "import time\nasync def run():\n    time.sleep(1) # noqa: STRATO001\n    time.sleep(2) # strato: ignore[STRATO001] expires=2099-01-01 -- tracked\n    time.sleep(3) # strato: ignore[STRATO001] expires=2000-01-01\n    time.sleep(4) # strato: ignore[STRATO999]\n    time.sleep(5); s = '# noqa: STRATO001'\n",
    );
    let data = check(temp.path(), &["."], 1);
    assert_eq!(data["coverage"]["waived"], 2);
    assert_eq!(data["coverage"]["findings"], 3);
    assert_eq!(data["coverage"]["warning_count"], 2);
    assert!(
        data["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|w| w["kind"] == "configuration")
    );
}

#[test]
fn budgets_and_severity_are_independent_of_grouping() {
    let temp = project(&format!("{SOURCE}    load()\n"));
    let root = temp.path();
    let config = root.join("pyproject.toml");
    fs::write(&config, "[tool.strato]\nmax_findings=1").unwrap();
    let data = check(root, &["."], 1);
    assert_eq!(data["coverage"]["findings"], 2);
    assert_eq!(data["diagnostics"].as_array().unwrap().len(), 1);
    fs::write(&config, "[tool.strato]\nmax_findings=2").unwrap();
    check(root, &[".", "--all-paths"], 0);
    fs::write(&config, "[tool.strato]").unwrap();
    check(root, &[".", "--severity", "warning"], 0);
    fs::write(&config, "[tool.strato]\nfail_on='warning'").unwrap();
    check(root, &[".", "--severity", "warning"], 1);
}

#[test]
fn degraded_coverage_can_fail_without_findings() {
    let temp = project("import missing_company_module\nasync def run(fn): fn()\n");
    let root = temp.path();
    let report = check(root, &["."], 0);
    assert_eq!(
        report["coverage"]["unresolved_sites"]["app.py"][0]["line"],
        2
    );
    assert_eq!(
        report["coverage"]["unresolved_imports"]["app.py"][0],
        "missing_company_module"
    );
    fs::write(
        root.join("pyproject.toml"),
        "[tool.strato]\nfail_on_warning=true",
    )
    .unwrap();
    check(root, &["."], 1);
    fs::write(
        root.join("pyproject.toml"),
        "[tool.strato]\nfail_on_unresolved=true",
    )
    .unwrap();
    check(root, &["."], 1);
    fs::write(root.join("pyproject.toml"), "[tool.strato]").unwrap();
    let strict = check(root, &[".", "--strict"], 1);
    assert_eq!(
        strict["coverage"]["policy_failures"],
        json!(["analysis_warnings", "unresolved_calls"])
    );
}

#[test]
fn broken_selection_has_no_usable_analysis_even_with_valid_siblings() {
    let temp = project("async def broken(:\n");
    let root = temp.path();
    fs::write(root.join("valid.py"), "pass\n").unwrap();
    let data = check(root, &["app.py", "--output", "sarif"], 3);
    let invocation = &data["runs"][0]["invocations"][0];
    assert_eq!(invocation["executionSuccessful"], false);
    assert_eq!(
        invocation["properties"]["coverage"]["failed_files"],
        json!(["app.py"])
    );
    assert_eq!(
        invocation["toolExecutionNotifications"][0]["level"],
        "warning"
    );
    check(root, &["."], 0);
    fs::write(
        root.join("pyproject.toml"),
        "[tool.strato]\nfail_on_warning=true",
    )
    .unwrap();
    check(root, &["."], 1);
}

#[test]
fn file_selection_retains_both_sides_of_an_import() {
    let temp = project("from helper import load\nasync def run(): load()\n");
    let root = temp.path();
    fs::write(
        root.join("helper.py"),
        "import time\ndef load(): time.sleep(1)\n",
    )
    .unwrap();
    fs::write(root.join("other.py"), SOURCE).unwrap();
    for file in ["app.py", "helper.py"] {
        let data = check(root, &[file], 1);
        assert_eq!(data["coverage"]["selected_files"], json!([file]));
        assert_eq!(
            data["coverage"]["analyzed_files"],
            json!(["app.py", "helper.py", "other.py"])
        );
        assert_eq!(data["coverage"]["findings"], 1);
    }
    fs::write(
        root.join("pyproject.toml"),
        "[tool.strato]\nexclude=['helper.py']\nfail_on_warning=true",
    )
    .unwrap();
    let partial = check(root, &["app.py"], 1);
    assert_eq!(
        partial["coverage"]["omitted_local_files"]["app.py"],
        json!(["helper.py"])
    );
}

#[test]
fn sarif_paths_include_service_even_from_service_directory() {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir(temp.path().join(".git")).unwrap();
    for name in ["api", "worker"] {
        let service = temp.path().join(name);
        fs::create_dir(&service).unwrap();
        fs::write(service.join("pyproject.toml"), "[tool.strato]\n").unwrap();
        fs::write(service.join("app.py"), SOURCE).unwrap();
        let data = check(&service, &[".", "--output", "sarif"], 1);
        let result = &data["runs"][0]["results"][0];
        for place in ["locations", "relatedLocations"] {
            assert_eq!(
                result[place][0]["physicalLocation"]["artifactLocation"]["uri"],
                format!("{name}/app.py")
            );
        }
        assert_eq!(
            result["partialFingerprints"]["stratoIntervention/v1"]
                .as_str()
                .unwrap()
                .len(),
            64
        );
    }
}

#[test]
fn runtime_dispatch_requires_an_existing_read_and_preserves_declared_edges() {
    let temp = project(
        r"
import time
class Payload:
    @property
    def size(self): time.sleep(1)
class File(Payload):
    @property
    def size(self): time.sleep(2)
async def send(body: Payload): return body.size
async def other(body: Payload): return body.size
",
    );
    let root = temp.path();
    let config = r#"
[[tool.strato.property-dispatch]]
caller = "app.send"
declared = "app.Payload.size"
implementation = "app.File.size"
"#;
    let plain = check(root, &[".", "--all-paths"], 1);
    assert_eq!(plain["coverage"]["findings"], 2);
    fs::write(root.join("pyproject.toml"), config).unwrap();
    let modeled = check(root, &[".", "--all-paths"], 1);
    assert_eq!(modeled["coverage"]["findings"], 3);
    assert_eq!(
        modeled["coverage"]["property_dispatch"][0]["caller"],
        "app.send"
    );
    let file_hits = modeled["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|hit| hit["terminal_location"]["line"] == 8)
        .collect::<Vec<_>>();
    assert_eq!(file_hits.len(), 1);
    assert_eq!(file_hits[0]["intervention_location"]["line"], 9);
    for invalid in [
        config.replace("app.send", "app.missing"),
        config.replace("app.send", "app.File.size"),
        config.replace("app.File.size", "app.File.other"),
        format!("{config}{config}"),
    ] {
        fs::write(root.join("pyproject.toml"), invalid).unwrap();
        check(root, &["."], 2);
    }
}
