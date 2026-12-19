//! The troubleshooting report follows normal analysis without running Python.
use serde_json::{Value, json};
use std::{fs, process::Command};
use tempfile::TempDir;

fn project(source: &str) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("pyproject.toml"),
        "[project]\nrequires-python = '>=3.11'\n[tool.strato]\noutput_format = 'sarif'\n",
    )
    .unwrap();
    fs::write(dir.path().join("app.py"), source).unwrap();
    dir
}

fn run(dir: &TempDir, args: &[&str], exit: i32) -> String {
    let result = Command::new(env!("CARGO_BIN_EXE_strato"))
        .current_dir(dir.path())
        .env_remove("VIRTUAL_ENV")
        .env_remove("CONDA_PREFIX")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(exit), "{result:?}");
    if exit == 2 {
        assert_eq!(result.stdout, [] as [u8; 0]);
        return String::from_utf8(result.stderr).unwrap();
    }
    assert!(result.stderr.is_empty(), "{result:?}");
    String::from_utf8(result.stdout).unwrap()
}

fn doctor(dir: &TempDir, args: &[&str], exit: i32) -> Value {
    let args = [&["doctor", "--output", "json"][..], args].concat();
    let report: Value = serde_json::from_str(&run(dir, &args, exit)).unwrap();
    assert_eq!(report["version"], "1.0");
    assert_eq!(report["exit_code"], exit);
    report
}

#[test]
fn inspection_shares_scope_and_reports_coverage_without_failing_on_findings() {
    let dir = project("from helpers import wait\nasync def go(): wait()\n");
    fs::write(
        dir.path().join("helpers.py"),
        "import time\ndef wait(): time.sleep(1)\n",
    )
    .unwrap();
    fs::write(dir.path().join("ignored.py"), "pass\n").unwrap();
    fs::write(dir.path().join(".gitignore"), "ignored.py\n").unwrap();
    let report = doctor(&dir, &["app.py"], 0);
    assert_eq!(
        report["project_root"],
        json!(dir.path().canonicalize().unwrap())
    );
    assert_eq!(report["environment"]["python_version"], "3.11");
    assert_eq!(report["environment"]["metadata_source"], "resolver");
    assert_eq!(report["coverage"]["selected_files"], json!(["app.py"]));
    assert_eq!(
        report["coverage"]["analyzed_files"],
        json!(["app.py", "helpers.py"])
    );
    assert_eq!(
        report["coverage"]["skipped"]["ignored.py"],
        "excluded by .gitignore"
    );
    assert_eq!(report["coverage"]["findings"], 1);
    assert_eq!(report["coverage"]["policy_failures"], json!([]));
    let selected = doctor(&dir, &["app.py", "--selected-only", "--strict"], 1);
    assert_eq!(
        selected["coverage"]["omitted_local_files"]["app.py"],
        json!(["helpers.py"])
    );
    assert!(selected["advice"].to_string().contains("--selected-only"));
    let text = run(&dir, &["doctor", "app.py"], 0);
    assert!(text.contains("Python 3.11"));
    assert!(text.contains("Skipped ignored.py"));
    assert!(text.contains("strato check"));
}

#[test]
fn metadata_is_read_without_executing_project_or_changing_import_paths() {
    let dir = project("from pathlib import Path\nPath('executed').touch()\nimport aiohttp\n");
    let metadata = dir.path().join("site-packages/aiohttp-3.14.5.dist-info");
    fs::create_dir_all(&metadata).unwrap();
    fs::write(
        metadata.join("METADATA"),
        "Name: aiohttp\nVersion: 3.14.5\n",
    )
    .unwrap();
    let normal = doctor(&dir, &["--python-version", "3.12"], 0);
    let args = [
        "--site-packages",
        "site-packages",
        "--python-version",
        "3.12",
    ];
    let report = doctor(&dir, &args, 0);
    assert_eq!(report, doctor(&dir, &args, 0));
    let environment = &report["environment"];
    assert_eq!(environment["metadata_source"], "explicit");
    assert_eq!(
        environment["metadata_directories"],
        json!(["site-packages"])
    );
    assert_eq!(
        environment["site_packages"],
        normal["environment"]["site_packages"]
    );
    let catalog: Value = serde_json::from_str(&run(&dir, &["overrides"], 0)).unwrap();
    assert_eq!(report["catalog"]["revision"], catalog["revision"]);
    assert_eq!(report["catalog"]["reviewed"]["aiohttp"], json!(["3.14.5"]));
    let check: Value = serde_json::from_str(&run(
        &dir,
        &[&["check", "--output", "json"][..], &args].concat(),
        0,
    ))
    .unwrap();
    assert_eq!(report["coverage"], check["coverage"]);
    assert!(check["coverage"].get("site_packages").is_none());
    assert_eq!(
        report["coverage"]["library_overrides"]["aiohttp"]["status"],
        "matched"
    );
    assert!(!dir.path().join("executed").exists());
    assert!(
        run(&dir, &["doctor", "--site-packages", "missing"], 2)
            .contains("Cannot read --site-packages")
    );
}

#[test]
fn advises_on_unresolved_imports_calls_and_unreviewed_versions() {
    let dir = project("import missing_dependency\nasync def go(fn): fn()\n");
    let metadata = dir.path().join("site-packages/httpx-99.1.dist-info");
    fs::create_dir_all(&metadata).unwrap();
    fs::write(metadata.join("METADATA"), "Name: httpx\nVersion: 99.1\n").unwrap();
    let args = ["--site-packages", "site-packages"];
    let report = doctor(&dir, &args, 0);
    assert_eq!(
        report["coverage"]["library_overrides"]["httpx"]["status"],
        "unsupported"
    );
    assert_eq!(
        report["coverage"]["unresolved_imports"]["app.py"],
        json!(["missing_dependency"])
    );
    assert_eq!(report["coverage"]["unresolved_calls"], 1);
    assert!(report["advice"].to_string().contains("stub_paths"));
    let text = run(
        &dir,
        &["doctor", "--strict", "--site-packages", "site-packages"],
        1,
    );
    for expected in [
        "missing_dependency",
        "app.py:2:",
        "overrides httpx 99.1",
        "analysis_warnings",
        "unresolved_calls",
    ] {
        assert!(text.contains(expected), "{text}");
    }
    fs::write(dir.path().join("app.py"), "pass\n").unwrap();
    doctor(&dir, &["--strict", "--site-packages", "site-packages"], 0);
    fs::write(dir.path().join("app.py"), "def (\n").unwrap();
    let broken = doctor(&dir, &args, 3);
    assert_eq!(broken["coverage"]["failed_files"], json!(["app.py"]));
}

#[test]
fn automatic_selection_uses_the_resolver_environment_and_rechecks_installs() {
    let dir = project("pass\n");
    let venv = dir.path().join(".venv");
    let site = venv.join(if cfg!(windows) {
        "Lib/site-packages"
    } else {
        "lib/python3.11/site-packages"
    });
    let metadata = site.join("httpx-0.28.1.dist-info");
    fs::create_dir_all(&metadata).unwrap();
    fs::write(
        venv.join("pyvenv.cfg"),
        "home = /mock-python/bin\nversion = 3.11.2\ninclude-system-site-packages = false\n",
    )
    .unwrap();
    fs::write(metadata.join("METADATA"), "Name: httpx\nVersion: 0.28.1\n").unwrap();
    let report = doctor(&dir, &["--cache"], 0);
    let env = &report["environment"];
    assert_eq!(env["site_packages"], json!([site]));
    assert_eq!(env["site_packages"], env["metadata_directories"]);
    assert_eq!(
        report["coverage"]["library_overrides"]["httpx"]["status"],
        "matched"
    );
    fs::write(metadata.join("METADATA"), "Name: httpx\nVersion: 0.28.2\n").unwrap();
    let broken = doctor(&dir, &["--cache", "--strict"], 0);
    assert_eq!(
        broken["coverage"]["library_overrides"]["httpx"]["status"],
        "invalid_metadata"
    );
    assert!(broken["warnings"].to_string().contains("--site-packages"));
}
