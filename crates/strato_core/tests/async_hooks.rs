//! Execute manager and registered hooks at the actual invocation site.
use std::fs;
use strato_core::{AnalysisOptions, analyze_path_with_options, reporter::Diagnostic};

fn analyze(source: &str, public_api: bool) -> Vec<Diagnostic> {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("main.py"), source).unwrap();
    let mut options = AnalysisOptions::defaults();
    options.public_api = public_api;
    let result = analyze_path_with_options(root.path(), &options).unwrap();
    assert!(
        result
            .report
            .warnings
            .iter()
            .all(|warning| warning.message == "Unresolvable import: python_multipart.multipart"),
        "{:?}",
        result.report.warnings
    );
    result.report.diagnostics
}

const MANAGER: &str = r"
import time
class Manager:
    async def __aenter__(self):
        time.sleep(1)
        return self
    async def __aexit__(self, *args):
        time.sleep(2)
class Derived(Manager): pass
async def run():
    async with Derived() as m:
        pass
async def construct():
    return Manager()
async def unknown(obj):
    async with obj:
        pass
";

#[test]
fn concrete_async_manager_implicitly_awaits_both_hooks() {
    let hits = analyze(MANAGER, false);
    assert_eq!(hits.len(), 2, "{hits:#?}");
    assert!(hits.iter().all(|d| d.chain[0].function == "run"));
    for name in ["Manager.__aenter__", "Manager.__aexit__"] {
        assert!(hits.iter().any(|d| d.chain[1].function == name));
    }
}

#[test]
fn public_manager_remains_an_entry_when_used_locally() {
    let hits = analyze(MANAGER, true);
    let mut entries: Vec<_> = hits.iter().map(|d| d.chain[0].function.as_str()).collect();
    entries.sort_unstable();
    assert_eq!(
        entries,
        ["Manager.__aenter__", "Manager.__aexit__", "run", "run"]
    );
}

#[test]
fn annotations_and_incomplete_protocols_are_not_concrete_managers() {
    let hits = analyze(
        r"
import time
class Base:
    async def __aenter__(self): time.sleep(1)
    async def __aexit__(self,*args): pass
class Partial:
    async def __aenter__(self): time.sleep(2)
async def ambiguous(x: Base):
    async with x: pass
    async with Partial(): pass
",
        false,
    );
    assert_eq!(hits.len(), 2);
    assert!(
        hits.iter()
            .all(|d| d.chain[0].function.ends_with(".__aenter__"))
    );
}

#[test]
fn registered_hooks_run_on_consumption_only() {
    let hits = analyze(
        r"
from python_multipart.multipart import MultipartParser as Parser
import time
def slow(): time.sleep(1)
def delayed():
    time.sleep(2)
    yield 1
async def local():
    callbacks = {'a': slow, 'b': print}
    callbacks['a']()
async def parse(data):
    callbacks = {'on_end': slow, 'on_header_begin': delayed}
    parser = Parser(b'x', callbacks)
    parser.write(data)
async def create():
    return Parser(b'x', {'on_end': slow})
async def changed(data):
    callbacks = {'on_end': slow}
    callbacks.clear()
    Parser(b'x', callbacks).write(data)
async def replaced(data):
    parser = Parser(b'x', {'on_end': slow})
    parser.set_callback('end', None)
    parser.write(data)
async def unrelated(data):
    Parser(b'x', {'bad_event': slow, 'on_end': slow, 'on_end': print}).write(data)
    Parser(b'x', {'on_end': slow}).write(b'')
",
        false,
    );
    let mut entries: Vec<_> = hits.iter().map(|d| d.chain[0].function.as_str()).collect();
    entries.sort_unstable();
    assert_eq!(entries, ["local", "parse"], "{hits:#?}");
}

#[test]
fn explicit_protocol_calls_do_not_create_additional_public_roots() {
    let hits = analyze(
        r"
import time
class Client:
    async def __aenter__(self):
        time.sleep(1)
async def use():
    await Client().__aenter__()
",
        true,
    );
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].chain[0].function, "use");
}

#[test]
fn custom_construction_does_not_lend_a_nominal_protocol_to_a_caller() {
    let hits = analyze(
        r"
import time
from abc import ABC
class AbstractManager(ABC):
    async def __aenter__(self): time.sleep(1)
    async def __aexit__(self,*args): pass
class Model(AbstractManager): pass
async def caller():
    async with Model(): pass
",
        false,
    );
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].chain[0].function, "AbstractManager.__aenter__");
}

#[test]
fn concrete_contextlib_manager_enters_the_awaited_hooks() {
    let hits = analyze(
        r"
import time
from contextlib import AbstractAsyncContextManager as Manager
from abc import abstractmethod as required
class Ready(Manager):
    async def __aenter__(self):
        time.sleep(1)
        return self
    async def __aexit__(self, *args): pass
class Abstract(Ready):
    @required
    def pending(self): ...
async def start():
    async with Ready(): pass
async def unknown(obj: Ready):
    async with obj: pass
async def invalid():
    async with Abstract(): pass
",
        true,
    );
    let mut entries: Vec<_> = hits.iter().map(|d| d.chain[0].function.as_str()).collect();
    entries.sort_unstable();
    assert_eq!(entries, ["Ready.__aenter__", "start"], "{hits:?}");
}
