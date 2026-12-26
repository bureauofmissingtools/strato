//! End-to-end checks for implicit lock acquisition and path joins.
use strato_core::{AnalysisOptions, analyze_path_with_options, reporter::Diagnostic};

fn analyze(source: &str, version: &str) -> Vec<Diagnostic> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("main.py"), source).unwrap();
    let mut options = AnalysisOptions::defaults();
    options.python_version = Some(version.to_owned());
    let result = analyze_path_with_options(dir.path(), &options).unwrap();
    assert!(
        result.report.warnings.is_empty(),
        "{:?}",
        result.report.warnings
    );
    result.report.diagnostics
}

#[test]
fn preserves_concrete_path_through_proven_string_joins() {
    let hits = analyze(
        r"from pathlib import Path as FilePath, PurePath

def component(name):
    return str(name).lower()

async def store(root: FilePath, name: str):
    path = FilePath('cache') / component(name)
    path.mkdir()
    path = path / FilePath(name).name
    path.write_bytes(b'data')
    (root / component(name)).resolve()

class Other:
    def __rtruediv__(self, left):
        return self
    def write_bytes(self, data):
        pass

class CustomPath(FilePath):
    def __truediv__(self, right):
        return Other()

def variable(x):
    if x:
        return Other()
    return 'key'

async def ambiguous(left, right, flag, other: Other):
    (left / component(flag)).mkdir()
    (FilePath('base') / right).mkdir()
    (FilePath('base') / other).write_bytes(b'data')
    (FilePath('base') / variable(flag)).write_bytes(b'data')
    (CustomPath('base') / component(flag)).write_bytes(b'data')
    (PurePath('base') / component(flag)).resolve()
    value = FilePath('base') / component(flag)
    if flag:
        value = Other()
    value.write_bytes(b'data')
",
        "3.12",
    );
    let terminals = hits
        .iter()
        .map(|hit| {
            (
                hit.terminal_location.line,
                hit.chain.last().unwrap().function.as_str(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        terminals,
        [
            (8, "pathlib.Path.mkdir"),
            (10, "pathlib.Path.write_bytes"),
            (11, "pathlib.Path.resolve")
        ],
        "{hits:#?}"
    );
}

#[test]
fn with_enters_shared_primitive_locks_on_the_executing_thread() {
    let source = r"import asyncio, threading
from threading import Lock as Mutex
shared = Mutex()

class Store:
    def __init__(self):
        self.guard = threading.Lock()
    def update(self):
        with self.guard:
            pass

def guarded(guard: Mutex):
    with guard:
        pass

store = Store()
async def save():
    with shared:
        pass
    store.update()
    guarded(shared)

class Lock:
    def __enter__(self): pass
    def __exit__(self, *args): pass

class Singleton:
    guard = threading.Lock()
    value = None
    @classmethod
    def get(cls):
        if cls.value is None:
            with cls.guard:
                if cls.value is None:
                    cls.value = object()
        return cls.value

async def clean(store: Store, unknown, lock: Lock, gate: asyncio.Lock):
    with lock, unknown, Mutex():
        pass
    own = Mutex()
    with own:
        pass
    guarded(own)
    Store().update()
    store.update()
    Singleton.get()
    Singleton.get()
    recursive = threading.RLock()
    with recursive:
        with recursive:
            pass
    async with gate:
        pass
    shared.acquire(blocking=False)
    await asyncio.to_thread(store.update)
";
    for version in ["3.12", "3.13"] {
        let hits = analyze(source, version);
        let mut locations = hits
            .iter()
            .map(|hit| {
                assert_eq!(hit.chain[0].function, "save");
                assert_eq!(hit.chain.last().unwrap().function, "threading.Lock.acquire");
                (hit.terminal_location.line, hit.terminal_location.column)
            })
            .collect::<Vec<_>>();
        locations.sort_unstable();
        assert_eq!(locations, [(9, 14), (13, 10), (18, 10)], "{hits:#?}");
    }
}
