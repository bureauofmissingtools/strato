#![allow(missing_docs)]

use std::process::Command;

use serde_json::Value;

fn fixture_path(name: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name);
    path.to_string_lossy().into_owned()
}

fn run_strato(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_strato"))
        .args(args)
        .output()
        .expect("run strato")
}

fn stdout_json(output: &std::process::Output) -> Value {
    serde_json::from_slice(&output.stdout).expect("stdout is valid JSON")
}

#[test]
fn short_help_focuses_on_everyday_commands_and_options() {
    let short = run_strato(&["-h"]);
    let long = run_strato(&["--help"]);
    assert!(short.status.success() && long.status.success());
    let short = String::from_utf8_lossy(&short.stdout);
    let long = String::from_utf8_lossy(&long.stdout);
    for name in ["check", "diff", "record"] {
        assert!(short.contains(&format!("  {name} ")), "{short}");
    }
    for name in ["report", "overrides"] {
        assert!(!short.contains(name) && !long.contains(name));
    }
    let check = run_strato(&["check", "-h"]);
    assert!(check.status.success());
    let text = String::from_utf8_lossy(&check.stdout);
    let options: Vec<_> = text
        .split_whitespace()
        .filter(|s| s.starts_with("--"))
        .collect();
    assert_eq!(
        options,
        [
            "--config",
            "--output",
            "--severity",
            "--all-paths",
            "--details",
            "--help"
        ]
    );
}

#[test]
fn retired_commands_are_rejected_even_with_help() {
    for name in [
        "starvation",
        "stress",
        "doctor",
        "impact",
        "report",
        "overrides",
    ] {
        let output = run_strato(&[name, "--help"]);
        assert_eq!(output.status.code(), Some(2), "{name}: {output:?}");
        assert_eq!(output.stdout, [] as [u8; 0]);
        assert!(String::from_utf8_lossy(&output.stderr).contains("unrecognized subcommand"));
    }
}

#[test]
fn retired_check_flags_are_rejected() {
    for flag in [
        "--intervention-strategy",
        "--max-findings",
        "--fail-on",
        "--fail-on-warning",
        "--fail-on-unresolved",
        "--cache",
        "--clear-cache",
        "--limit",
        "--selected-only",
        "--first-party",
    ] {
        let result = run_strato(&["check", flag]);
        assert_eq!(result.status.code(), Some(2), "{flag}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("unexpected argument"),
            "{flag}"
        );
    }
}

#[test]
fn help_documents_check_options() {
    let output = run_strato(&["check", "--help"]);

    assert!(output.status.success(), "help failed: {output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    for option in [
        "--config",
        "--output",
        "--impact",
        "--explain-coverage",
        "--fix",
        "--strict",
        "--baseline",
        "--severity",
        "--no-cache",
        "--python-version",
        "--quiet",
        "--verbose",
    ] {
        assert!(
            stdout.contains(option),
            "missing {option} in help: {stdout}"
        );
    }
}

#[test]
fn json_output_reports_blocking_diagnostics_and_exit_code_one() {
    let output = run_strato(&[
        "check",
        &fixture_path("a01_direct_blocking"),
        "--output",
        "json",
    ]);

    assert_eq!(output.status.code(), Some(1), "output: {output:?}");
    assert!(output.stderr.is_empty(), "stderr: {output:?}");
    let json = stdout_json(&output);
    assert_eq!(json["version"], "2.0");
    assert!(
        json["diagnostics"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
    );
    assert!(json["warnings"].is_array());
    assert!(
        json["diagnostics"][0]
            .get("intervention_strategy")
            .is_none()
    );
}

#[test]
fn json_output_returns_zero_when_no_blocking_issues_exist() {
    let output = run_strato(&[
        "check",
        &fixture_path("a05_sync_only_safe"),
        "--output",
        "json",
    ]);

    assert_eq!(output.status.code(), Some(0), "output: {output:?}");
    let json = stdout_json(&output);
    assert!(json["diagnostics"].as_array().is_some_and(Vec::is_empty));
    assert!(json["warnings"].is_array());
}

#[test]
fn sarif_output_uses_basic_v2_1_0_shape() {
    let output = run_strato(&[
        "check",
        &fixture_path("a01_direct_blocking"),
        "--output",
        "sarif",
    ]);

    assert_eq!(output.status.code(), Some(1), "output: {output:?}");
    let json = stdout_json(&output);
    assert_eq!(json["version"], "2.1.0");
    assert_eq!(json["runs"][0]["tool"]["driver"]["name"], "strato");
    assert!(
        json["runs"][0]["results"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
    );
}

#[test]
fn text_output_does_not_use_scaffold_message() {
    let output = run_strato(&["check", &fixture_path("a05_sync_only_safe")]);

    assert_eq!(output.status.code(), Some(0), "output: {output:?}");
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !combined.contains("not implemented"),
        "scaffold leaked: {combined}"
    );
}

#[test]
fn fatal_config_errors_exit_two() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let config_path = tempdir.path().join("pyproject.toml");
    std::fs::write(&config_path, "[tool.strato]\npython_version = '3.16'\n")
        .expect("write invalid config");
    std::fs::write(
        tempdir.path().join("main.py"),
        "async def main():\n    pass\n",
    )
    .expect("write source");

    let output = run_strato(&[
        "check",
        tempdir.path().to_str().expect("utf8 path"),
        "--config",
        config_path.to_str().expect("utf8 config path"),
        "--output",
        "json",
    ]);

    assert_eq!(output.status.code(), Some(2), "output: {output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("Invalid python_version"));
}

#[test]
fn no_analyzable_sources_exit_three() {
    let tempdir = tempfile::tempdir().expect("tempdir");

    let output = run_strato(&[
        "check",
        tempdir.path().to_str().expect("utf8 path"),
        "--output",
        "json",
    ]);

    assert_eq!(output.status.code(), Some(3), "output: {output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("No analyzable source files"));
}
