//! Regression tests for first-use and already-loaded module bodies.
use std::fs;
use strato_core::{AnalysisOptions, analyze_path_with_options};

const HEAVY: &str = "import time\ntime.sleep(1)\ndef run(): time.sleep(2)\n";

fn assert_handlers(files: &[(&str, &str)], expected: &[&str]) {
    let root = tempfile::tempdir().unwrap();
    for &(name, source) in files {
        let path = root.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, source).unwrap();
    }
    let out = analyze_path_with_options(
        root.path(),
        &AnalysisOptions {
            python_version: Some("3.12".to_owned()),
            group_by_site: false,
            ..AnalysisOptions::defaults()
        },
    )
    .unwrap();
    assert!(out.report.warnings.is_empty(), "{:?}", out.report.warnings);
    let diagnostics = out.report.diagnostics;
    let mut actual = diagnostics
        .iter()
        .map(|d| d.chain[0].function.as_str())
        .collect::<Vec<_>>();
    actual.sort_unstable();
    assert_eq!(actual, expected, "{diagnostics:#?}");
}

#[test]
fn cached_imports_do_not_hide_direct_calls_or_reloads() {
    assert_handlers(
        &[
            ("heavy.py", HEAVY),
            (
                "entry.py",
                r"
from importlib import reload as refresh
async def cached():
    import heavy
async def explicit():
    import heavy
    heavy.run()
async def reloaded():
    refresh(h)
import heavy as h
",
            ),
        ],
        // The reload reads the source and then runs the module's sleep.
        &["explicit", "reloaded", "reloaded"],
    );
}

#[test]
fn transitive_imports_do_not_warm_other_entries() {
    assert_handlers(
        &[
            ("heavy.py", HEAVY),
            ("helper.py", "def use(): import heavy\n"),
            ("cycle.py", "import startup\nimport heavy as h\n"),
            ("startup.py", "import cycle\n"),
            (
                "warm.py",
                "import startup, helper\nasync def warm(): helper.use()\n",
            ),
            (
                "cold.py",
                "from helper import use\nasync def cold(): use()\n",
            ),
        ],
        &["cold"],
    );
}

#[test]
fn conditional_or_optional_imports_do_not_guarantee_initialization() {
    assert_handlers(
        &[
            ("heavy.py", HEAVY),
            (
                "maybe.py",
                "import os\nif os.getenv('PRELOAD'): import heavy\nasync def maybe(): import heavy\n",
            ),
            (
                "optional.py",
                "try: import heavy\nexcept ImportError: pass\nasync def optional(): import heavy\n",
            ),
            (
                "typing_only.py",
                "from typing import TYPE_CHECKING\nif TYPE_CHECKING: import heavy\nasync def typing_only(): import heavy\n",
            ),
        ],
        &["maybe", "optional", "typing_only"],
    );
}

#[test]
fn package_initializers_are_cold_only_for_external_entries() {
    assert_handlers(
        &[
            ("pkg/__init__.py", HEAVY),
            ("pkg/child.py", "value = 1\n"),
            ("pkg/sibling.py", "async def sibling(): import pkg.child\n"),
            ("entry.py", "async def first(): import pkg.child as other\n"),
            (
                "loaded.py",
                "import pkg\nasync def again(): import pkg.child\n",
            ),
        ],
        &["first"],
    );
}

#[test]
fn named_and_relative_submodule_aliases_are_resolved_without_guessing() {
    assert_handlers(
        &[
            ("pkg/__init__.py", "shadow = 42\n"),
            ("pkg/child.py", HEAVY),
            ("pkg/shadow.py", HEAVY),
            (
                "pkg/sibling.py",
                "async def sibling(): from . import child as c\n",
            ),
            (
                "entry.py",
                "async def first(): from pkg import child as c\nasync def attr(): from pkg import shadow\n",
            ),
            (
                "loaded.py",
                "from pkg import child as loaded\nasync def again(): import pkg.child\n",
            ),
        ],
        &["first", "sibling"],
    );
}

#[test]
fn a_new_sibling_does_not_restart_its_package() {
    assert_handlers(
        &[
            ("pkg/__init__.py", "from . import config\n"),
            ("pkg/config.py", HEAVY),
            (
                "pkg/entry.py",
                "async def use(): from .plugin import name\n",
            ),
            ("pkg/plugin.py", "from pkg import config\nname = 'plugin'\n"),
        ],
        &[],
    );
}

#[test]
fn repeated_local_imports_are_scoped_to_one_invocation() {
    assert_handlers(
        &[
            ("heavy.py", HEAVY),
            (
                "entry.py",
                r"
async def first():
    import heavy as h
    from heavy import run
async def second():
    import heavy
async def branches(flag):
    if flag:
        import heavy
    else:
        import heavy as other
",
            ),
        ],
        &["branches", "branches", "first", "second"],
    );
}
