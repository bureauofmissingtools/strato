//! Differential tests for cross-file invalidation and policy changes.
use std::{fs, path::Path};

use strato_core::{
    AnalysisOptions, AnalysisSession, analyze_path_with_options, impact::check_in_session,
};

fn compare(session: &mut AnalysisSession, root: &Path) -> usize {
    let (actual, _) =
        check_in_session(Some(session), &[root], &AnalysisOptions::defaults(), |_| {
            std::collections::BTreeSet::new()
        })
        .unwrap();
    let fresh = analyze_path_with_options(
        root,
        &AnalysisOptions {
            no_cache: true,
            ..AnalysisOptions::defaults()
        },
    )
    .unwrap();
    assert_eq!(actual.exit_code, fresh.exit_code);
    assert_eq!(actual.report.to_json_value(), fresh.report.to_json_value());
    assert_eq!(
        serde_json::json!(actual.coverage),
        serde_json::json!(fresh.coverage)
    );
    assert_eq!(
        serde_json::json!(actual.scan),
        serde_json::json!(fresh.scan)
    );
    actual.report.diagnostics.len()
}

fn rewrite(path: &Path, text: &str) {
    let modified = fs::metadata(path).unwrap().modified().unwrap();
    fs::write(path, text).unwrap();
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(modified)
        .unwrap();
}

#[test]
fn unchanged_caller_follows_reexports_and_repairs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("app.py"),
        "from bridge import work\nasync def main(): work(1)\n",
    )
    .unwrap();
    let bridge = root.join("bridge.py");
    let slow = "from time import sleep as work\n";
    fs::write(&bridge, slow).unwrap();
    let mut session = AnalysisSession::default();
    for (source, count) in [
        (slow, 1),
        ("from math import floor as work\n", 0),
        ("def broken(:\n", 0),
        (slow, 1),
    ] {
        rewrite(&bridge, source);
        assert_eq!(compare(&mut session, root), count);
        assert_eq!(compare(&mut session, root), count);
    }
    fs::remove_file(bridge).unwrap();
    assert_eq!(compare(&mut session, root), 0);
}

#[test]
fn stubs_and_import_shadowing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("types")).unwrap();
    fs::write(
        root.join("pyproject.toml"),
        "[tool.strato]\nstub_paths=['types']\n",
    )
    .unwrap();
    fs::write(
        root.join("app.py"),
        "import client\nasync def main(): client.fetch()\n",
    )
    .unwrap();
    let stub = root.join("types/client.pyi");
    let mut session = AnalysisSession::default();
    assert_eq!(compare(&mut session, root), 0);
    for (source, count) in [
        (
            "from strato import blocking\n@blocking\ndef fetch() -> None: ...\n",
            1,
        ),
        ("def fetch() -> None: ...\n", 0),
    ] {
        fs::write(&stub, source).unwrap();
        assert_eq!(compare(&mut session, root), count);
    }
    fs::remove_file(stub).unwrap();
    fs::write(
        root.join("client.py"),
        "import time\ndef fetch(): time.sleep(1)\n",
    )
    .unwrap();
    assert_eq!(compare(&mut session, root), 1);
}

#[test]
fn external_sources_and_new_import_candidates() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let env = root.join(".venv");
    let site = env.join(if cfg!(windows) {
        "Lib/site-packages"
    } else {
        "lib/python3.11/site-packages"
    });
    fs::create_dir_all(&site).unwrap();
    fs::write(
        env.join("pyvenv.cfg"),
        "home = /mock-python/bin\nversion = 3.11.2\ninclude-system-site-packages = false\n",
    )
    .unwrap();
    fs::write(
        root.join("app.py"),
        "import sdk\nasync def main(): sdk.fetch()\n",
    )
    .unwrap();
    let mut session = AnalysisSession::default();
    assert_eq!(compare(&mut session, root), 0);
    let sdk = site.join("sdk.py");
    let slow = "import time\ndef fetch(): time.sleep(1)\n";
    fs::write(&sdk, slow).unwrap();
    assert_eq!(compare(&mut session, root), 1);
    rewrite(&sdk, "import math\ndef fetch(): math.floor(1)\n");
    assert_eq!(compare(&mut session, root), 0);
    rewrite(&sdk, slow);
    assert_eq!(compare(&mut session, root), 1);
    fs::write(root.join("sdk.py"), "def fetch(): pass\n").unwrap();
    assert_eq!(compare(&mut session, root), 0);
}

#[test]
fn response_reuse_tracks_sources_stubs_and_settings() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source = root.join("example.py");
    let options = AnalysisOptions::defaults();
    let unchanged = |s: &AnalysisSession| s.rediscover(&[root], &options).unwrap().1;
    let mut session = AnalysisSession::default();
    fs::write(&source, "async def run(): pass\n").unwrap();
    assert!(!unchanged(&session));
    compare(&mut session, root);
    assert!(unchanged(&session));
    rewrite(&source, "async def new(): pass\n");
    assert!(!unchanged(&session));
    compare(&mut session, root);
    let stub = root.join("helper.pyi");
    fs::write(&stub, "def run() -> None: ...\n").unwrap();
    assert!(!unchanged(&session));
    compare(&mut session, root);
    assert!(unchanged(&session));
    fs::write(
        root.join("pyproject.toml"),
        "[tool.strato]\nmax_findings=2\n",
    )
    .unwrap();
    assert!(!unchanged(&session));
    fs::remove_file(&stub).unwrap();
    assert!(!unchanged(&session));
}

#[test]
fn response_reuse_rejects_new_rules_and_external_rewrites() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let env = root.join(".venv");
    let sdk = env.join(if cfg!(windows) {
        "Lib/site-packages/sdk"
    } else {
        "lib/python3.11/site-packages/sdk"
    });
    fs::create_dir_all(&sdk).unwrap();
    fs::write(
        env.join("pyvenv.cfg"),
        "home = /mock-python/bin\nversion = 3.11.2\ninclude-system-site-packages = false\n",
    )
    .unwrap();
    fs::write(
        root.join("app.py"),
        "import sdk\nasync def main(): sdk.fetch()\n",
    )
    .unwrap();
    let module = sdk.join("__init__.py");
    fs::write(&module, "import time\ndef fetch(): time.sleep(1)\n").unwrap();
    let options = AnalysisOptions::defaults();
    let unchanged = |s: &AnalysisSession| s.rediscover(&[root], &options).unwrap().1;
    let mut session = AnalysisSession::default();
    assert_eq!(compare(&mut session, root), 1);
    assert!(unchanged(&session));
    let sidecar = sdk.join("_strato.toml");
    fs::write(&sidecar, "invalid = true").unwrap();
    assert!(!unchanged(&session));
    fs::remove_file(sidecar).unwrap();
    rewrite(&module, "import math\ndef fetch(): math.floor(1)\n");
    assert!(!unchanged(&session));
    assert_eq!(compare(&mut session, root), 0);
    fs::write(
        root.join("excluded.pyw"),
        "# /// script\n# dependencies = []\n# ///\n",
    )
    .unwrap();
    assert!(!unchanged(&session));
}

#[test]
fn missing_cache_and_cycle_edits_require_reanalysis() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("pyproject.toml"),
        "[tool.strato]\ncache_enabled=true\n",
    )
    .unwrap();
    fs::write(
        root.join("app.py"),
        "from lib import work\nasync def main(): work()\n",
    )
    .unwrap();
    let module = root.join("lib.py");
    let options = AnalysisOptions::defaults();
    let unchanged = |session: &AnalysisSession| session.rediscover(&[root], &options).unwrap().1;
    let mut session = AnalysisSession::default();
    for (body, count) in [
        ("def work(): pass\n", 0),
        (
            "import time\ndef work(): loop()\ndef loop(): work(); time.sleep(1)\n",
            1,
        ),
        ("def work(): pass\n", 0),
    ] {
        fs::write(&module, body).unwrap();
        assert!(!unchanged(&session));
        assert_eq!(compare(&mut session, root), count);
        assert!(unchanged(&session));
    }
    fs::remove_dir_all(root.join(".strato_cache")).unwrap();
    assert!(!unchanged(&session));
    compare(&mut session, root);
    assert!(unchanged(&session));
}

#[test]
fn newly_created_environment_invalidates_a_failed_import() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("app.py"),
        "import strato_sdk_demo\nasync def main(): strato_sdk_demo.fetch()\n",
    )
    .unwrap();
    let mut session = AnalysisSession::default();
    assert_eq!(compare(&mut session, root), 0);
    let env = root.join(".venv");
    let site = env.join(if cfg!(windows) {
        "Lib/site-packages"
    } else {
        "lib/python3.11/site-packages"
    });
    fs::create_dir_all(&site).unwrap();
    fs::write(
        env.join("pyvenv.cfg"),
        "home = /mock-python/bin\nversion = 3.11.2\ninclude-system-site-packages = false\n",
    )
    .unwrap();
    fs::write(
        site.join("strato_sdk_demo.py"),
        "import time\ndef fetch(): time.sleep(1)\n",
    )
    .unwrap();
    assert!(
        !session
            .rediscover(&[root], &AnalysisOptions::defaults())
            .unwrap()
            .1
    );
    assert_eq!(compare(&mut session, root), 1);
}

#[test]
fn large_script_project_revalidates_edits_errors_and_report_detail() {
    use strato_core::{impact::check_discovered, types::OutputFormat};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for i in 0..256 {
        fs::write(root.join(format!("module_{i}.py")), "x = 1\n").unwrap();
    }
    let script = root.join("runner.py");
    let first = "# /// script\n# requires-python = '>=3.11'\n# ///\nprint(1)\n";
    fs::write(&script, first).unwrap();
    let work = root.join("work.py");
    let slow = "import time\ndef run(): time.sleep(1)\n";
    fs::write(&work, slow).unwrap();
    fs::write(
        root.join("app.py"),
        "from work import run\nasync def main(): run()\n",
    )
    .unwrap();
    let mut session = AnalysisSession::default();
    let mut check = |group_by_site| {
        let options = AnalysisOptions {
            group_by_site,
            output_format: Some(OutputFormat::Json),
            ..AnalysisOptions::defaults()
        };
        let (manifest, valid) = session.rediscover(&[root], &options).unwrap();
        assert!(!valid);
        let (actual, _) = check_discovered(Some(&mut session), manifest, &[root], &options, |_| {
            std::collections::BTreeSet::new()
        })
        .unwrap();
        assert!(session.rediscover(&[root], &options).unwrap().1);
        let fresh = analyze_path_with_options(
            root,
            &AnalysisOptions {
                no_cache: true,
                ..options
            },
        )
        .unwrap();
        assert_eq!(actual.report.to_json_value(), fresh.report.to_json_value());
        assert_eq!(
            serde_json::json!(actual.coverage),
            serde_json::json!(fresh.coverage)
        );
        actual.report.diagnostics.len()
    };
    assert_eq!(check(true), 1);
    assert_eq!(check(false), 1);
    rewrite(&work, "import math\ndef run(): math.floor(1)\n");
    assert_eq!(check(false), 0);
    rewrite(&work, "def broken(:\n");
    assert_eq!(check(false), 0);
    rewrite(&script, &first.replace("3.11", "3.12"));
    assert_eq!(check(false), 0);
    rewrite(&work, slow);
    assert_eq!(check(false), 1);
}
