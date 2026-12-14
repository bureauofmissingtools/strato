//! Regressions for preserving callable identity and the time of execution.
use std::fs;
use strato_core::{
    AnalysisOptions, analyze_path_with_options, discovery::discover_project,
    graph_builder::build_call_graph, parser::parse_project, semantics::analyze_semantics,
};

fn project(source: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("main.py"), source).unwrap();
    dir
}

fn report(source: &str) -> serde_json::Value {
    let dir = project(source);
    analyze_path_with_options(dir.path(), &AnalysisOptions::defaults())
        .unwrap()
        .report
        .to_json_value()
}

#[test]
fn canonical_aliases_and_first_party_calls_preserve_transitive_paths() {
    for (import, callee) in [
        ("import time", "time.sleep"),
        ("import time as t", "t.sleep"),
        ("from time import sleep", "sleep"),
        ("from time import sleep as pause", "pause"),
        ("from sqlite3 import connect", "connect"),
        ("from requests import get", "get"),
    ] {
        let dir = project(
            "import helper\nfrom helper import slow\nasync def first(): helper.slow()\nasync def second(): slow()\n",
        );
        fs::write(
            dir.path().join("helper.py"),
            format!("{import}\ndef slow(): {callee}(1)\n"),
        )
        .unwrap();
        let out = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults())
            .unwrap()
            .report
            .to_json_value();
        let hits = out["diagnostics"].as_array().unwrap();
        assert_eq!(hits.len(), 2, "{import}: {out}");
        for hit in hits {
            assert_eq!(hit["code"], "STRATO002");
            assert_eq!(hit["chain"][1]["function"], "helper.slow");
        }
    }
}

#[test]
fn member_resolution_ignores_unrelated_methods_operators_and_shadowed_modules() {
    let disk = "class Disk:\n    def get(self,k): time.sleep(1)\n";
    let memory = "class Memory:\n    def get(self,k): pass\n";
    for classes in [format!("{disk}{memory}"), format!("{memory}{disk}")] {
        let out = report(&format!(
            r"import time
{classes}
class Noise:
    def __add__(self, other): time.sleep(1)
    def __call__(self): time.sleep(1)
    def sleep(self,t): pass
async def clean(d: dict, m: Memory, time: Noise, unknown):
    d.get(1)
    m.get(1)
    time.sleep(1)
    unknown()
    unknown.get(1)
    return 6 * 7
async def hit(d: Disk):
    d.get(1)
"
        ));
        assert_eq!(out["diagnostics"].as_array().unwrap().len(), 1, "{out}");
        assert_eq!(out["diagnostics"][0]["chain"][1]["function"], "Disk.get");
    }
}

#[test]
fn known_file_socket_and_session_calls_use_actual_receivers() {
    let out = report(
        r"import socket, requests
from pathlib import Path
async def handler(p: Path, sock: socket.socket):
    open('x')
    input()
    p.read_text()
    sock.recv(10)
    s = requests.Session()
    s.get('url')
    requests.Session().get('url')
",
    );
    assert_eq!(out["diagnostics"].as_array().unwrap().len(), 6, "{out}");
}

#[test]
fn deferred_bodies_are_separate_from_eager_argument_evaluation() {
    let out = report(
        r"import asyncio, time
from functools import partial
from asyncio import to_thread
def make():
    time.sleep(1)
    return print
async def safe():
    def unused(): time.sleep(1)
    await to_thread(lambda: time.sleep(1))
    await asyncio.get_running_loop().run_in_executor(None, lambda: time.sleep(1))
    return lambda: time.sleep(1)
async def eager():
    await to_thread(make())
async def partial_arg():
    await to_thread(partial(print, make()))
async def data():
    await asyncio.to_thread(print, make())
",
    );
    let hits = out["diagnostics"].as_array().unwrap();
    assert_eq!(hits.len(), 3, "{out}");
    for hit in hits {
        assert_eq!(hit["chain"][1]["function"], "make");
    }
}

#[test]
fn executor_identification_materializes_protected_edges_only_when_available() {
    let dir = project(
        r"import asyncio
from asyncio import to_thread as offload
from time import sleep
from functools import partial
from strato import unblocker
@unblocker(callable_param='target')
def wrapper(*, target): pass
async def handler(loop: asyncio.AbstractEventLoop):
    await loop.run_in_executor(None, lambda: sleep(1))
    await loop.run_in_executor(None, partial(sleep, 1))
    await offload(sleep, 1)
    wrapper(target=sleep)
",
    );
    for (version, expected) in [("3.8", 3), ("3.9", 4)] {
        fs::write(
            dir.path().join("pyproject.toml"),
            format!("[tool.strato]\npython_version='{version}'\n"),
        )
        .unwrap();
        let manifest = discover_project(dir.path(), &AnalysisOptions::defaults()).unwrap();
        let parsed = parse_project(&manifest).unwrap();
        let facts = analyze_semantics(&parsed).unwrap();
        let graph = build_call_graph(
            &parsed.syntax_by_path,
            &facts,
            &manifest.blocking_database,
            &manifest.config.executor_wrappers,
        );
        let protected = graph
            .edges()
            .iter()
            .filter(|e| e.protected && e.in_executor && e.via.is_some())
            .count();
        assert_eq!(
            protected,
            expected,
            "{version}: {:?}",
            graph.edge_snapshots()
        );
    }
}

#[test]
fn standard_library_import_spellings_are_equivalent() {
    let dir = tempfile::tempdir().unwrap();
    let mut expected = std::collections::BTreeSet::new();
    for (module, function, args) in [
        ("time", "sleep", "1"),
        ("os", "listdir", "'.'"),
        ("os", "scandir", "'.'"),
        ("os", "stat", "'.'"),
        ("os", "system", "'true'"),
        ("glob", "glob", "'*.py'"),
        ("shutil", "copy", "'a', 'b'"),
        ("shutil", "move", "'a', 'b'"),
        ("subprocess", "run", "['true']"),
        ("socket", "create_connection", "('localhost', 80)"),
        ("sqlite3", "connect", "':memory:'"),
        ("io", "open", "'x'"),
    ] {
        for (index, (import, call)) in [
            (format!("import {module}"), format!("{module}.{function}")),
            (format!("import {module} as lib"), format!("lib.{function}")),
            (
                format!("from {module} import {function}"),
                function.to_owned(),
            ),
            (
                format!("from {module} import {function} as work"),
                "work".to_owned(),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let file = format!("case_{module}_{function}_{index}.py");
            fs::write(dir.path().join(&file), format!(
                "{import}\ndef helper(): return {call}({args})\nasync def handler(): return helper()\n"
            )).unwrap();
            expected.insert(file);
        }
    }
    let out = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults())
        .unwrap()
        .report
        .to_json_value();
    assert_eq!(out["warnings"], serde_json::json!([]));
    for hit in out["diagnostics"].as_array().unwrap() {
        assert_eq!(hit["code"], "STRATO002");
        assert!(
            expected.remove(hit["primary_location"]["file"].as_str().unwrap()),
            "{hit}"
        );
    }
    assert!(expected.is_empty(), "missed {expected:?}");
}
