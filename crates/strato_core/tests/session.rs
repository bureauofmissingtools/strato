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
