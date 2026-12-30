//! Rebinding and variadic keyword defaults constrain only the current invocation.
use std::fs;
use strato_core::{AnalysisOptions, analyze_path_with_options};

fn handlers(source: &str) -> Vec<String> {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("main.py"), source).unwrap();
    let result = analyze_path_with_options(root.path(), &AnalysisOptions::defaults()).unwrap();
    assert_eq!(result.report.warnings, []);
    let mut names = result
        .report
        .diagnostics
        .into_iter()
        .map(|d| d.chain[0].function.clone())
        .collect::<Vec<_>>();
    names.sort_unstable();
    names
}

#[test]
fn omitted_bool_keyword_and_multiple_nullable_overrides() {
    let names = handlers(
        r"
import time
def connect(*, proxy=True, sock=None, **options):
    if 'old' in options:
        options.pop('old')
    local: bool = options.pop('local', False)
    if local:
        proxy = None
    if sock is not None:
        proxy = None
    if proxy is True:
        proxy = discover()
    if local:
        time.sleep(1)
    elif proxy is not None:
        time.sleep(2)
def discover(): return 'some address'
async def direct(): connect(proxy=None)
async def direct_with_extras(): connect(proxy=None, old=42)
async def address(): connect(proxy='address')
async def auto(): connect()
async def unix(): connect(local=True)
async def unknown(**options): connect(proxy=None, **options)
",
    );
    assert_eq!(names, ["address", "auto", "unix", "unknown"]);
}

#[test]
fn mutations_and_unknown_overrides_keep_paths_feasible() {
    let names = handlers(
        r"
import time
def overwritten(**options):
    options['local'] = True
    local = options.pop('local', False)
    if local: time.sleep(1)
def aliased(**options):
    ref = options
    ref['local'] = True
    local = options.pop('local', False)
    if local: time.sleep(1)
def changed(value, a, b):
    if a: value = None
    if b: value = 'something'
    if value is not None: time.sleep(1)
async def one(): overwritten()
async def two(): aliased()
async def three(a,b): changed(None,a,b)
",
    );
    assert_eq!(names, ["one", "three", "two"]);
}

#[test]
fn explicit_false_overrides_true_default_and_other_keys_are_independent() {
    let names = handlers(
        r"
import time
def wait(**options):
    skip = options.pop('skip', False)
    enabled = options.pop('enabled', True)
    if enabled and not skip:
        time.sleep(1)
async def enabled(): wait()
async def disabled(): wait(enabled=False)
async def skipped(): wait(skip=True)
async def dynamic(flag): wait(enabled=flag)
",
    );
    assert_eq!(names, ["dynamic", "enabled"]);
}
