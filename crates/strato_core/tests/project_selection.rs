//! Regression tests for project, selection and config boundaries in CI.

use std::fs;

use strato_core::{
    AnalysisOptions, analyze_path_with_options,
    discovery::{DiscoverError, discover_paths, discover_project},
    types::{AnalysisWarning, DiagnosticSeverity},
};

#[test]
fn caller_and_helper_file_args_include_the_call_graph_without_unrelated_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path();
    fs::create_dir_all(project.join("src/pkg")).unwrap();
    fs::write(
        project.join("pyproject.toml"),
        "[project]\nrequires-python='>=3.12'\n",
    )
    .unwrap();
    fs::write(project.join("src/pkg/__init__.py"), "").unwrap();
    fs::write(
        project.join("src/pkg/helper.py"),
        "import time\ndef load(): time.sleep(5)\n",
    )
    .unwrap();
    fs::write(
        project.join("src/pkg/routes.py"),
        "from .helper import load\nasync def handler(): load()\n",
    )
    .unwrap();
    fs::write(
        project.join("worker.py"),
        "import time\nasync def main(): time.sleep(10)\n",
    )
    .unwrap();
    let options = AnalysisOptions::defaults();
    let full = analyze_path_with_options(project, &options).unwrap();
    assert_eq!(full.report.diagnostics.len(), 2);
    assert_eq!(full.source_files, 4);
    assert_eq!(full.coverage.python_version, "3.12");
    assert_eq!(full.coverage.source_roots, ["src", "."]);
    for selected in ["src/pkg/routes.py", "src/pkg/helper.py"] {
        let result = analyze_path_with_options(project.join(selected), &options).unwrap();
        assert_eq!(result.source_files, 4);
        assert_eq!(result.coverage.selected_files.len(), 1);
        assert!(result.coverage.selected_files.contains(selected));
        assert_eq!(result.report.diagnostics.len(), 1);
        assert_eq!(result.report.diagnostics[0].chain[0].function, "handler");
        assert_eq!(
            result.report.diagnostics[0].chain.last().unwrap().function,
            "time.sleep"
        );
        assert!(
            result.report.warnings.is_empty(),
            "{:?}",
            result.report.warnings
        );
    }
    let manifest = discover_project(
        project.join("src/pkg/routes.py"),
        &AnalysisOptions {
            selected_only: true,
            ..options
        },
    )
    .unwrap();
    assert_eq!(manifest.files.len(), 1);
}

#[test]
fn gitignore_applies_to_ancestors_and_nested_overrides_without_hiding_skipped_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src/generated")).unwrap();
    fs::write(root.join("pyproject.toml"), "[tool.strato]\n").unwrap();
    fs::write(root.join(".gitignore"), "generated/\nold*.py\n").unwrap();
    fs::write(root.join("src/.gitignore"), "!old_keep.py\n").unwrap();
    let ignored = root.join("src/generated/skip.py");
    let kept = root.join("src/old_keep.py");
    for path in [&ignored, &kept, &root.join("src/old.py")] {
        fs::write(path, "pass\n").unwrap();
    }
    let report = discover_project(root, &AnalysisOptions::defaults()).unwrap();
    assert_eq!(report.files.len(), 1);
    assert!(report.files[0].path.ends_with("old_keep.py"));
    assert_eq!(report.skipped.len(), 2);
    assert_eq!(report.warnings, []);
    for selected_only in [true, false] {
        let explicit = discover_paths(
            &[&ignored, &kept],
            &AnalysisOptions {
                selected_only,
                ..AnalysisOptions::defaults()
            },
        )
        .unwrap();
        assert_eq!(explicit.files.len(), 1);
        assert!(
            matches!(explicit.warnings.as_slice(),[AnalysisWarning::SkippedInput{path,reason}] if path.ends_with("skip.py") && reason.contains(".gitignore"))
        );
    }
    let unfiltered = discover_project(
        root,
        &AnalysisOptions {
            no_gitignore: true,
            ..AnalysisOptions::defaults()
        },
    )
    .unwrap();
    assert_eq!(unfiltered.files.len(), 3);
    assert!(unfiltered.skipped.is_empty());
}

#[test]
fn explicit_source_boundary_preserves_a_machine_readable_exclusion_reason() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/app.py"), "pass").unwrap();
    fs::write(
        root.join("pyproject.toml"),
        "[tool.strato]\nsrc_roots=['src']\n",
    )
    .unwrap();
    fs::write(root.join("worker.py"), "pass").unwrap();
    let manifest = discover_paths(
        &[root.join("src"), root.join("worker.py")],
        &AnalysisOptions::defaults(),
    )
    .unwrap();
    assert_eq!(manifest.files.len(), 1);
    assert!(
        matches!(manifest.warnings.as_slice(),[AnalysisWarning::SkippedInput{path,reason}] if path.ends_with("worker.py") && reason.contains("src_roots"))
    );
    assert!(matches!(
        discover_project(root.join("worker.py"), &AnalysisOptions::defaults()),
        Err(DiscoverError::NoAnalyzableSourceFiles)
    ));
}

#[test]
fn python_target_uses_supported_stable_minor_and_honors_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("app.py"), "pass").unwrap();
    let path = root.join("pyproject.toml");
    for (requirement, expected) in [
        (">=3.12.4,<4", "3.12"),
        (">3.10.1,!=3.10.*, <3.13", "3.11"),
        ("~=3.11.6", "3.11"),
        ("==3.10.*", "3.10"),
        ("==3.9.2", "3.9"),
        (">=3.6", "3.7"),
    ] {
        fs::write(
            &path,
            format!("[project]\nrequires-python='{requirement}'\n"),
        )
        .unwrap();
        let manifest = discover_project(root, &AnalysisOptions::defaults()).unwrap();
        assert_eq!(manifest.config.python_version, expected, "{requirement}");
    }
    fs::write(&path, "[project]\nrequires-python='>=3.16'\n").unwrap();
    assert!(discover_project(root, &AnalysisOptions::defaults()).is_err());
    let opts = AnalysisOptions {
        python_version: Some("3.12".into()),
        ..AnalysisOptions::defaults()
    };
    let result = analyze_path_with_options(root, &opts).unwrap();
    assert_eq!(result.coverage.python_version, "3.12");
    fs::write(
        &path,
        "[project]\nrequires-python='>=3.16'\n[tool.strato]\npython_version='3.13'\n",
    )
    .unwrap();
    let manifest = discover_project(root, &AnalysisOptions::defaults()).unwrap();
    assert_eq!(manifest.config.python_version, "3.13");
}

#[test]
fn invalid_rule_names_and_policy_settings_fail_before_analysis() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("app.py"), "pass").unwrap();
    for line in [
        "max_findings=-1",
        "fail_on_warning=1",
        "fail_on='info'",
        "baseline=''",
        "respect_gitignore='true'",
        "src_roots=[]",
        "cache_dir=' '",
        "blocking.remove=['time.slepe']",
        "blocking.blocking_modules=['m..n']",
        "blocking.add=[{name='bad name',help='offload',category='other'}]",
        "executor-wrappers.'offload.run'={callable_param=''}",
        "executor-wrappers.''={callable_param=0}",
    ] {
        fs::write(
            root.join("pyproject.toml"),
            format!("[tool.strato]\n{line}\n"),
        )
        .unwrap();
        assert!(
            matches!(
                discover_project(root, &AnalysisOptions::defaults()),
                Err(DiscoverError::Config { .. })
            ),
            "{line}"
        );
    }
    fs::write(
        root.join("pyproject.toml"),
        "[tool.strato]
fail_on_warning=true
fail_on_unresolved=true
fail_on='warning'
max_findings=2
baseline='old.json'
",
    )
    .unwrap();
    let cfg = discover_project(root, &AnalysisOptions::defaults())
        .unwrap()
        .config;
    assert_eq!(cfg.fail_on, DiagnosticSeverity::Warning);
    assert!(cfg.fail_on_warning && cfg.fail_on_unresolved);
    assert_eq!(cfg.max_findings, 2);
    assert_eq!(cfg.baseline.unwrap(), cfg.root.join("old.json"));
}

#[test]
fn nested_project_inherits_repository_ignores_without_scanning_repository() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join(".git")).unwrap();
    fs::write(root.join(".gitignore"), "/service/generated.py\n").unwrap();
    fs::write(root.join("other.py"), "pass").unwrap();
    let service = root.join("service");
    fs::create_dir(&service).unwrap();
    fs::write(service.join("main.py"), "pass").unwrap();
    fs::write(service.join("generated.py"), "pass").unwrap();
    for configured in [false, true] {
        if configured {
            fs::write(service.join("pyproject.toml"), "[tool.strato]").unwrap();
        }
        let manifest = discover_project(&service, &AnalysisOptions::defaults()).unwrap();
        assert_eq!(manifest.files.len(), 1);
        assert!(manifest.files[0].path.ends_with("main.py"));
        assert_eq!(manifest.skipped.len(), 1);
    }
}
