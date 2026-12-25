#![allow(missing_docs)]

use assert_cmd::Command;
use serde_json::Value;
use std::{fs, path::Path, process::Output, time::Duration};

fn check(root: &Path, args: &[&str], exit: i32) -> Output {
    let output = Command::new(env!("CARGO_BIN_EXE_strato"))
        .current_dir(root)
        .timeout(Duration::from_secs(10))
        .arg("check")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(exit), "{output:?}");
    output
}

const BLOCKER: &str = "import time\nasync def handler(): time.sleep(1)\n";

#[test]
fn single_file_obeys_parent_config_and_cli_precedence() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src/child")).unwrap();
    fs::write(
        root.join("pyproject.toml"),
        "[tool.strato]\noutput_format='json'\nseverity='warning'\n",
    )
    .unwrap();
    fs::write(root.join("src/child/pyproject.toml"), "[tool.other]\n").unwrap();
    fs::write(root.join("src/child/x.py"), BLOCKER).unwrap();
    fs::write(root.join("src/other.py"), BLOCKER).unwrap();
    let output = check(root, &["src/child/x.py"], 0);
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let findings = report["diagnostics"].as_array().unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["primary_location"]["file"], "src/child/x.py");
    assert_eq!(findings[0]["severity"], "warning");
    let output = check(
        root,
        &[
            "src",
            "src/child",
            "--severity",
            "error",
            "--output",
            "text",
        ],
        1,
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(text.matches("STRATO001").count(), 2, "{text}");
    assert!(text.contains("error"), "{text}");
}

#[test]
fn multiple_files_share_a_graph_and_skip_unselected_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("utils.py"),
        "import time\ndef helper(): time.sleep(1)\n",
    )
    .unwrap();
    fs::write(
        root.join("main.py"),
        "from utils import helper\nasync def handler(): helper()\n",
    )
    .unwrap();
    fs::write(root.join("ignored.py"), BLOCKER).unwrap();
    let output = check(root, &["main.py", "utils.py", "--output", "json"], 1);
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let findings = report["diagnostics"].as_array().unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["code"], "STRATO002");
}

#[test]
fn path_selection_respects_directory_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("pkg")).unwrap();
    fs::write(root.join("pkg/app.py"), "pass\n").unwrap();
    fs::write(root.join("pkg/app_other.py"), BLOCKER).unwrap();
    fs::write(root.join("pkg_other.py"), BLOCKER).unwrap();
    let quiet = check(root, &["pkg/app.py", "--quiet"], 0);
    assert_eq!(quiet.stdout, b"");
    let output = check(root, &["pkg", "--output", "json"], 1);
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let findings = report["diagnostics"].as_array().unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["primary_location"]["file"], "app_other.py");
}

#[test]
fn discovery_skips_virtualenvs_globs_and_symlink_cycles() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for name in [".venv/lib", "generated", "build_env"] {
        fs::create_dir_all(root.join(name)).unwrap();
        fs::write(root.join(name).join("blocker.py"), BLOCKER).unwrap();
    }
    fs::write(root.join("build_env/pyvenv.cfg"), "").unwrap();
    fs::write(root.join("main.py"), "pass\n").unwrap();
    fs::write(root.join("test_a.py"), BLOCKER).unwrap();
    fs::write(
        root.join("pyproject.toml"),
        "[tool.strato]\nexclude=['**/test_*.py','**/generated/**']\n",
    )
    .unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(".", root.join("self")).unwrap();
    check(root, &["."], 0);
}

#[test]
fn malformed_nested_config_and_invalid_globs_are_fatal() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("main.py"), "pass\n").unwrap();
    for invalid in [
        "[tool]\nstrato=true",
        "[tool.strato]\nblocking=false",
        "[tool.strato]\nexecutor-wrappers=1",
        "[tool.strato]\nexclude=['[']",
    ] {
        fs::write(root.join("pyproject.toml"), invalid).unwrap();
        check(root, &["."], 2);
    }
}

#[test]
fn package_selection_preserves_its_import_root_without_scanning_siblings() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("outer/pkg")).unwrap();
    fs::write(root.join("outer/__init__.py"), "").unwrap();
    fs::write(root.join("outer/pkg/__init__.py"), "").unwrap();
    fs::write(
        root.join("outer/pkg/worker.py"),
        "import time\ndef work(): time.sleep(1)\n",
    )
    .unwrap();
    fs::write(
        root.join("outer/pkg/web.py"),
        "from .worker import work\nasync def handler(): work()\n",
    )
    .unwrap();

    for path in [".", "outer", "outer/pkg"] {
        let result = check(root, &[path, "--output", "json", "--no-cache"], 1);
        let report: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(report["warnings"], serde_json::json!([]), "{path}");
        assert_eq!(report["diagnostics"][0]["code"], "STRATO002", "{path}");
    }
    fs::write(root.join("outer/sibling.py"), BLOCKER).unwrap();
    let output = check(root, &["outer/pkg", "--output", "json"], 1);
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["diagnostics"].as_array().unwrap().len(), 1);
}

#[test]
fn reject_misspelled_keys_only_inside_strato_configuration() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("main.py"), "pass\n").unwrap();
    let config = root.join("pyproject.toml");
    for (input, key) in [
        (
            "[tool.strato]\nintervention_strategy='async-boundary'",
            "intervention_strategy",
        ),
        ("[tool.strato]\nexlcude=['tests']", "exlcude"),
        ("[tool.strato]\npython_verison='3.10'", "python_verison"),
        ("[tool.strato.blocking]\nremvoe=['time.sleep']", "remvoe"),
        ("[[tool.strato.blocking.add]]\nhelpp='async'", "helpp"),
        (
            "[tool.strato.executor-wrappers]\n'w.run'={callable_params=0}",
            "callable_params",
        ),
    ] {
        fs::write(&config, input).unwrap();
        let out = check(root, &["."], 2);
        assert!(String::from_utf8_lossy(&out.stderr).contains(key));
    }
    fs::write(
        config,
        "[tool.other]\npython_verison='3.10'\n[tool.strato]\n",
    )
    .unwrap();
    check(root, &["."], 0);
}

#[cfg(unix)]
#[test]
fn file_scan_does_not_adopt_a_shared_temporary_directory_as_its_repository() {
    let shared = tempfile::tempdir().unwrap();
    let input = shared.path().join("project");
    fs::create_dir(&input).unwrap();
    fs::create_dir(shared.path().join(".git")).unwrap();
    fs::write(shared.path().join(".gitignore"), "project/\n").unwrap();
    fs::write(shared.path().join("other.py"), BLOCKER).unwrap();
    fs::write(input.join("app.py"), BLOCKER).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_strato"))
        .current_dir(&input)
        .env("TMPDIR", shared.path())
        .args(["check", "app.py", "--no-cache", "--output", "sarif"])
        .assert()
        .code(1)
        .get_output()
        .stdout
        .clone();
    let log: Value = serde_json::from_slice(&output).unwrap();
    let run = &log["runs"][0];
    assert_eq!(
        run["invocations"][0]["properties"]["coverage"]["source_files"],
        1
    );
    assert_eq!(
        run["results"][0]["locations"][0]["physicalLocation"]["artifactLocation"]["uri"],
        "app.py"
    );
}
