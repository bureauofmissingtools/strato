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

fn explain(dir: &TempDir, args: &[&str], exit: i32) -> Value {
    let args = [
        &["check", "--explain-coverage", "--output", "json"][..],
        args,
    ]
    .concat();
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
    let report = explain(&dir, &["app.py"], 0);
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
    fs::write(dir.path().join(".gitignore"), "ignored.py\nhelpers.py\n").unwrap();
    let selected = explain(&dir, &["app.py", "--strict"], 1);
    assert_eq!(
        selected["coverage"]["omitted_local_files"]["app.py"],
        json!(["helpers.py"])
    );
    assert!(selected["advice"].to_string().contains(".gitignore"));
    fs::write(dir.path().join(".gitignore"), "ignored.py\n").unwrap();
    let text = run(&dir, &["check", "--explain-coverage", "app.py"], 0);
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
    let normal = explain(&dir, &["--python-version", "3.12"], 0);
    let args = [
        "--site-packages",
        "site-packages",
        "--python-version",
        "3.12",
    ];
    let report = explain(&dir, &args, 0);
    assert_eq!(report, explain(&dir, &args, 0));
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
    assert_eq!(
        report["catalog"]["revision"],
        report["coverage"]["library_overrides"]["aiohttp"]["revision"]
    );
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
        run(
            &dir,
            &["check", "--explain-coverage", "--site-packages", "missing"],
            2
        )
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
    let report = explain(&dir, &args, 0);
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
        &[
            "check",
            "--explain-coverage",
            "--strict",
            "--site-packages",
            "site-packages",
        ],
        1,
    );
    for expected in [
        "missing_dependency",
        "app.py:2:",
        "httpx  99.1 (unsupported)",
        "analysis_warnings",
        "unresolved_calls",
    ] {
        assert!(text.contains(expected), "{text}");
    }
    fs::write(dir.path().join("app.py"), "pass\n").unwrap();
    explain(&dir, &["--strict", "--site-packages", "site-packages"], 0);
    fs::write(dir.path().join("app.py"), "def (\n").unwrap();
    let broken = explain(&dir, &args, 3);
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
    fs::write(
        dir.path().join("pyproject.toml"),
        "[tool.strato]\npython_version='3.11'\ncache_enabled=true\n",
    )
    .unwrap();
    let report = explain(&dir, &[], 0);
    let env = &report["environment"];
    assert_eq!(env["site_packages"], json!([site]));
    assert_eq!(env["site_packages"], env["metadata_directories"]);
    assert_eq!(
        report["coverage"]["library_overrides"]["httpx"]["status"],
        "matched"
    );
    fs::write(metadata.join("METADATA"), "Name: httpx\nVersion: 0.28.2\n").unwrap();
    let broken = explain(&dir, &["--strict"], 0);
    assert_eq!(
        broken["coverage"]["library_overrides"]["httpx"]["status"],
        "invalid_metadata"
    );
    assert!(broken["warnings"].to_string().contains("--site-packages"));
}

#[test]
fn coverage_supports_text_and_json_and_rejects_mixed_policies() {
    let dir = project("import missing_dependency\n");
    assert!(!run(&dir, &["--help"], 0).contains("doctor"));
    assert!(run(&dir, &["check", "--help"], 0).contains("--explain-coverage"));
    let text = run(
        &dir,
        &["check", "--explain-coverage", "--output", "text"],
        0,
    );
    assert!(text.contains("missing_dependency"), "{text}");
    assert_eq!(explain(&dir, &[], 0)["coverage"]["warning_count"], 1);
    run(
        &dir,
        &["check", "--explain-coverage", "--output", "sarif"],
        2,
    );
    run(
        &dir,
        &[
            "check",
            "--explain-coverage",
            "--write-baseline",
            "debt.json",
        ],
        2,
    );
    assert!(!dir.path().join("debt.json").exists());
}

#[test]
fn advice_is_targeted_and_does_not_change_findings_or_machine_output() {
    let dir = project("import missing_dependency\nimport time\nasync def go(): time.sleep(1)\n");
    let text = run(&dir, &["check", "--output", "text"], 1);
    assert!(text.contains("STRATO001"), "{text}");
    assert!(text.contains("install missing dependencies"), "{text}");
    assert!(text.contains("strato check --explain-coverage"));
    assert!(!text.contains("failed files"));
    for args in [
        &["check", "--output", "text", "--quiet"][..],
        &["check", "--output", "json"],
        &["check", "--output", "sarif"],
    ] {
        let output = run(&dir, args, 1);
        assert!(output.contains("STRATO001"));
        assert!(!output.contains("Improve coverage"));
        assert!(!output.contains("--explain-coverage"));
        if !args.contains(&"--quiet") {
            let data: Value = serde_json::from_str(&output).unwrap();
            assert!(data.get("advice").is_none());
        }
    }
}

#[test]
fn advise_on_failed_files_and_omitted_definitions_even_without_findings() {
    let dir = project("from helpers import wait\nasync def go(): wait()\n");
    fs::write(dir.path().join("helpers.py"), "def wait(): pass\n").unwrap();
    let ignore = dir.path().join(".gitignore");
    fs::write(&ignore, "helpers.py\n").unwrap();
    let text = run(&dir, &["check", "app.py", "--output", "text"], 0);
    assert!(
        text.contains("Include the omitted local definitions"),
        "{text}"
    );
    fs::remove_file(ignore).unwrap();
    fs::write(dir.path().join("broken.py"), "def (\n").unwrap();
    let text = run(&dir, &["check", "--output", "text"], 0);
    assert!(text.contains("Review the failed files"), "{text}");
    assert!(!text.contains("omitted local definitions"));
}

#[test]
fn small_unresolved_counts_only_trigger_advice_when_the_gate_fails() {
    let dir = project("pass\n");
    let check = ["check", "--output", "text"];
    assert!(!run(&dir, &check, 0).contains("Improve coverage"));
    for n in [1, 9, 10] {
        let source = format!("async def go(fn):\n{}", "    fn()\n".repeat(n));
        fs::write(dir.path().join("app.py"), source).unwrap();
        let text = run(&dir, &check, 0);
        assert!(text.contains(&format!("{n} unresolved call")), "{text}");
        assert_eq!(text.contains("Improve coverage"), n == 10, "{text}");
        let strict = run(&dir, &["check", "--strict", "--output", "text"], 1);
        assert!(strict.contains("Check type annotations"), "{strict}");
        assert!(strict.contains("app.py:2:5"), "{strict}");
    }
}

#[test]
fn implicit_gaps_are_sorted_with_explicit_calls_and_explain_the_gate() {
    let dir = project(
        "async def show(obj, fn):\n    é = 1; fn(str(obj), repr(obj.value))\n    with obj: pass\n",
    );
    fs::write(
        dir.path().join("z.py"),
        "async def other(x): return len(x)\n",
    )
    .unwrap();
    let args = ["check", "--all-paths", "--output", "json"];
    let first = run(&dir, &args, 0);
    let check: Value = serde_json::from_str(&first).unwrap();
    assert_eq!(first, run(&dir, &args, 0));
    assert_eq!(check["diagnostics"], json!([]));
    assert_eq!(check["warnings"], json!([]));
    assert_eq!(check["coverage"]["unresolved_calls"], 6);
    assert_eq!(
        check["coverage"]["unresolved_sites"],
        json!({
            "app.py": [
                {"line": 2, "column": 12},
                {"line": 2, "column": 15, "implicit_operation": "__str__"},
                {"line": 2, "column": 25, "implicit_operation": "__repr__"},
                {"line": 3, "column": 5, "implicit_operation": "__enter__"},
                {"line": 3, "column": 5, "implicit_operation": "__exit__"}
            ],
            "z.py": [{"line": 1, "column": 28, "implicit_operation": "__len__"}]
        })
    );
    assert_eq!(explain(&dir, &[], 0)["coverage"], check["coverage"]);
    let strict = explain(&dir, &["--strict"], 1);
    assert_eq!(
        strict["coverage"]["policy_failures"],
        json!(["unresolved_calls"])
    );
    let text = run(&dir, &["check", "--explain-coverage", "--strict"], 1);
    assert_eq!(
        text,
        run(&dir, &["check", "--explain-coverage", "--strict"], 1)
    );
    assert!(
        text.contains("app.py:2:15  skipped implicit __str__ on an unknown receiver"),
        "{text}"
    );
    assert!(text.contains("Coverage gate failed  unresolved_calls"));
}

#[test]
fn strict_uses_receiver_evidence_after_local_binding_and_respects_shadowing() {
    let dir = project("def display(obj): return str(obj)\nasync def run(): return display(42)\n");
    assert_eq!(
        explain(&dir, &["--strict"], 0)["coverage"]["unresolved_calls"],
        0
    );
    fs::write(
        dir.path().join("app.py"),
        "def str(x): return 'safe'\nasync def show(obj): return str(obj)\n",
    )
    .unwrap();
    assert_eq!(
        explain(&dir, &["--strict"], 0)["coverage"]["unresolved_calls"],
        0
    );
    fs::write(dir.path().join("app.py"), "def display(obj): return str(obj)\ndef submit(x): return display(x)\nasync def show(obj): submit(True); submit(False); submit(obj)\n").unwrap();
    fs::write(
        dir.path().join("pyproject.toml"),
        "[tool.strato]\nfail_on_unresolved = true\n",
    )
    .unwrap();
    let text = run(&dir, &["check"], 1);
    assert!(
        text.contains(
            "First unresolved call at app.py:1:26 (implicit __str__ on an unknown receiver)"
        ),
        "{text}"
    );
    assert!(!text.contains("STRATO004"));
}
