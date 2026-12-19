//! CLI contract and positive/negative examples for opt-in starvation analysis.
use serde_json::{Value, json};
use std::{fs, process::Command};
use tempfile::TempDir;

fn project(source: &str) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("pyproject.toml"),
        "[tool.strato]\npython_version = '3.12'\n",
    )
    .unwrap();
    fs::write(dir.path().join("app.py"), source).unwrap();
    dir
}

fn run(dir: &TempDir, args: &[&str], exit: i32) -> String {
    let result = Command::new(env!("CARGO_BIN_EXE_strato"))
        .current_dir(dir.path())
        .args(args)
        .output()
        .unwrap();
    let stdout = String::from_utf8(result.stdout).unwrap();
    let stderr = String::from_utf8(result.stderr).unwrap();
    assert_eq!(result.status.code(), Some(exit), "{stdout}\n{stderr}");
    if exit == 2 {
        return stderr;
    }
    assert_eq!(stderr, "");
    stdout
}

fn scan(dir: &TempDir, args: &[&str], exit: i32) -> Value {
    let args = [&["starvation", "--output", "json"][..], args].concat();
    let r: Value = serde_json::from_str(&run(dir, &args, exit)).unwrap();
    assert_eq!(r["version"], "1.0");
    assert_eq!(r["exit_code"], exit);
    r
}

#[test]
fn large_ranges_and_busy_loops_are_separate_from_blocking_checks() {
    let dir = project(
        "async def refresh():\n    for i in range(100_000):\n        x = i * i\n    for j in range(30000,0,-3): pass\n    while True: pass\n",
    );
    let r = scan(&dir, &["--cache"], 1);
    assert_eq!(r, scan(&dir, &["--cache"], 1));
    assert_eq!(r, scan(&dir, &["--no-cache"], 1));
    let d = &r["diagnostics"];
    assert_eq!(r["coverage"]["findings"], 3);
    assert_eq!(d[0]["code"], "STARVATION001");
    assert_eq!(d[0]["kind"], "large_range");
    assert_eq!(d[0]["file"], "app.py");
    assert_eq!(d[0]["line"], 2);
    assert_eq!(d[0]["column"], 5);
    assert_eq!(d[0]["iterations"], 100_000);
    assert_eq!(d[1]["iterations"], 10_000);
    assert_eq!(d[2]["kind"], "busy_loop");
    assert!(run(&dir, &["starvation"], 1).contains("refresh (app.py:1)"));
    run(&dir, &["check"], 0);
}

#[test]
fn direct_await_can_hide_an_entire_chain_of_immediate_coroutines() {
    let dir = project(
        r"
from helpers import transform, inline, yields, cyclic
async def refresh(items):
    for x in items:
        await inline(x)
    for x in items:
        transform(x)
    for x in items:
        await yields(x)
    for x in items:
        await cyclic(x)
",
    );
    fs::write(
        dir.path().join("helpers.py"),
        r"
import asyncio
def transform(x): return x * x
async def leaf(x): return transform(x)
async def inline(x): return await leaf(x)
async def yields(x):
    await asyncio.sleep(0)
    return transform(x)
async def cyclic(x): return await cyclic(x)
",
    )
    .unwrap();
    let r = scan(&dir, &[], 1);
    assert_eq!(r["coverage"]["findings"], 2);
    let d = &r["diagnostics"];
    assert_eq!(d[0]["kind"], "input_loop");
    assert_eq!(d[0]["line"], 4);
    assert_eq!(d[0]["immediate_awaits"], json!(["inline"]));
    assert_eq!(d[1]["line"], 6);
    assert_eq!(d[1]["immediate_awaits"], json!([]));
}

#[test]
fn only_in_loop_helper_routes_are_reported_and_selection_is_preserved() {
    let dir = project(
        r"
import asyncio
from workers import run, background
async def refresh():
    run()
    await asyncio.to_thread(background)
",
    );
    fs::write(
        dir.path().join("workers.py"),
        r"
def run(): helper()
def helper():
    for i in range(100_000): pass
def background():
    while True: pass
",
    )
    .unwrap();
    fs::write(dir.path().join("other.py"), "pass\n").unwrap();
    let r = scan(&dir, &["app.py"], 1);
    assert_eq!(r["coverage"]["findings"], 1);
    let d = &r["diagnostics"][0];
    assert_eq!(d["file"], "workers.py");
    assert_eq!(
        d["chain"],
        json!([
            {"function":"refresh","line":4,"file":"app.py"},
            {"function":"run","line":2,"file":"workers.py"},
            {"function":"helper","line":3,"file":"workers.py"}
        ])
    );
    assert_eq!(
        scan(&dir, &["workers.py"], 1)["diagnostics"],
        r["diagnostics"]
    );
    scan(&dir, &["other.py"], 0);
    scan(&dir, &["workers.py", "--selected-only"], 0);
    fs::write(dir.path().join("app.py"),"import asyncio\nfrom workers import run\nasync def refresh(): await asyncio.to_thread(run)\n").unwrap();
    scan(&dir, &[], 0);
}

#[test]
fn small_loops_dead_code_unknown_calls_and_possible_suspensions_stay_quiet() {
    let dir = project(
        r"
import asyncio
from typing import TYPE_CHECKING
if TYPE_CHECKING:
    async def hidden():
        while True: pass
async def refresh(records, cb, ctx):
    for i in range(20_000):
        if not TYPE_CHECKING:
            await asyncio.sleep(0)
    for i in range(9_999): pass
    for i in range(20_000,0): pass
    for i in range(20_000,0,-10): pass
    for i in range(50_000): break
    for records[await cb()] in range(50_000): pass
    for i in range(50_000): await cb()
    for i in range(50_000): await asyncio.sleep(0)
    for i in range(50_000):
        async with ctx: pass
    for i in range(50_000):
        async for item in records: pass
    for i in range(50_000):
        items = [x async for x in records]
    for i in records: cb(i)
    if False:
        while True: pass
    return
    while True: pass
async def generator():
    for i in range(100_000): yield i
async def shadowed(range):
    for i in range(100_000): pass
",
    );
    let r = scan(&dir, &[], 0);
    assert_eq!(r["diagnostics"], json!([]));
    let strict = scan(&dir, &["--strict"], 1);
    assert_eq!(
        strict["coverage"]["policy_failures"],
        json!(["unresolved_calls"])
    );
}

#[test]
fn configured_budget_and_invalid_input_are_reported() {
    let dir = project("async def refresh():\n    while True: pass\n");
    fs::write(
        dir.path().join("pyproject.toml"),
        "[tool.strato]\nmax_findings = 1\n",
    )
    .unwrap();
    let r = scan(&dir, &[], 0);
    assert_eq!(r["coverage"]["findings"], 1);
    assert!(
        run(&dir, &["starvation", "--baseline", "ignore.json"], 2).contains("Blocking baselines")
    );
    fs::write(dir.path().join("app.py"), "async def broken(:\n").unwrap();
    let r = scan(&dir, &[], 3);
    assert_eq!(r["coverage"]["failed_files"], json!(["app.py"]));
}

#[test]
fn possible_suspensions_in_defaults_and_ambiguous_dispatch_are_preserved() {
    let dir = project(
        r"
import asyncio
class Slow:
    async def process(self): await asyncio.sleep(0)
class Fast:
    async def process(self): return 42
async def run(worker):
    for i in range(100_000): await worker.process()
async def refresh():
    await run(Fast())
    await run(Slow())
    for i in range(100_000):
        def consume(value=await asyncio.sleep(0)): pass
    for i in range(100_000):
        consume = lambda value=await asyncio.sleep(0): value
",
    );
    scan(&dir, &[], 0);
}

#[test]
fn repeated_work_requires_more_than_a_local_short_iterable() {
    let dir = project(
        r"
CONSTANTS = (1, 2, 3)
def process(value): return value * value
async def refresh(items):
    for i in CONSTANTS: process(i)
    seq = [1,2,3]
    for j in seq: process(j)
    short = range(4)
    for k in short: process(k)
    for x in items: process(x)
",
    );
    let r = scan(&dir, &[], 1);
    assert_eq!(r["coverage"]["findings"], 1);
    assert_eq!(r["diagnostics"][0]["line"], 10);
    assert_eq!(r["diagnostics"][0]["repeated_calls"], json!(["process"]));
    let text = run(&dir, &["starvation"], 1);
    assert!(text.contains("Repeated call to process"));
    assert!(text.contains("iteration count unknown"));
}

#[test]
fn ranking_prioritizes_nested_scans_and_transitive_filesystem_calls() {
    let dir = project(
        r"
import os
def work(x): return x + 1
def load(x): return inspect_file(x)
def inspect_file(x): return os.stat(x)
async def process(items, others):
    for item in items: work(item)
    for item in items:
        matches = [work(other) for other in others if item == other]
    for item in items:
        load(item)
",
    );
    let report = scan(&dir, &[], 1);
    let all = report["diagnostics"].as_array().unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(all[0]["line"], 8);
    assert_eq!(all[0]["priority"], "high");
    assert_eq!(all[1]["file_operations"], json!(["os.stat"]));
    assert_eq!(all[2]["priority"], "medium");
    let high = scan(&dir, &["--high-only"], 1);
    assert_eq!(high["filtered"], 1);
    assert_eq!(high["coverage"]["findings"], 2);
    assert_eq!(high["diagnostics"], json!(&all[..2]));
    assert_eq!(high, scan(&dir, &["--cache", "--high-only"], 1));
}

#[test]
fn ranking_preserves_overridable_and_exception_driven_candidates() {
    let dir = project(
        r"
class Provider:
    async def close(self): raise NotImplementedError
    async def fetch(self): return 42
async def run(items: list[Provider], source):
    for item in items: await item.close()
    for item in items: await item.fetch()
    try:
        while True: source.read()
    except EOFError:
        pass
async def setup():
    for i in range(50_000): pass
",
    );
    fs::write(
        dir.path().join("_trio.py"),
        "async def run():\n    while True: pass\n",
    )
    .unwrap();
    let r = scan(&dir, &[], 1);
    let all = r["diagnostics"].as_array().unwrap();
    assert_eq!(all.len(), 5);
    assert!(all.iter().all(|d| d["priority"] == "low"));
    let text = run(&dir, &["starvation"], 1);
    for reason in ["only raises", "overridden", "exception", "setup", "backend"] {
        assert!(text.contains(reason), "{text}");
    }
    let high = scan(&dir, &["--high-only"], 0);
    assert_eq!(high["filtered"], 5);
    assert_eq!(high["coverage"]["findings"], 0);
    assert_eq!(high["diagnostics"], json!([]));
    let strict = scan(&dir, &["--high-only", "--strict"], 1);
    assert_eq!(
        strict["coverage"]["policy_failures"],
        json!(["unresolved_calls"])
    );
}

#[test]
fn ranking_keeps_independent_work_even_with_a_virtual_await() {
    let dir = project(
        r"
class Section:
    async def render(self): return b'data'
async def render(sections: list[Section]):
    result: list[bytes] = []
    for section in sections:
        result.append(b'header')
        result.append(await section.render())
    return b''.join(result)
",
    );
    let r = scan(&dir, &["--high-only"], 1);
    let finding = &r["diagnostics"][0];
    assert_eq!(finding["priority"], "high");
    assert_eq!(finding["immediate_awaits"], json!(["Section.render"]));
    assert!(finding["evidence"].to_string().contains("list writes"));
}

#[test]
fn unproven_branch_does_not_erase_a_resolved_call() {
    let dir = project(
        r"
import os
def inspect_file(item): return os.stat(item)
def collect(items, seen):
    for item in items:
        if item not in seen:
            inspect_file(item)
async def handle(items, seen):
    if len(items) > 1:
        collect(items, seen)
",
    );
    let report = scan(&dir, &["--high-only"], 1);
    let finding = &report["diagnostics"][0];
    assert_eq!(finding["file_operations"], json!(["os.stat"]));
    assert!(finding["evidence"].to_string().contains("branch"));
    assert_eq!(finding["chain"][0]["function"], "handle");
}

#[test]
fn conditional_or_deferred_work_does_not_raise_priority() {
    let dir = project(
        r"
def convert(x): return str(x)
async def render(items, others):
    result: list[str] = []
    for item in items:
        if item is None:
            result.append('missing')
        else:
            result.append(convert(item))
        def deferred():
            for other in others: convert(other)
        stream = (convert(other) for other in others)
    return result
",
    );
    let report = scan(&dir, &[], 1);
    assert_eq!(report["coverage"]["findings"], 1);
    assert_eq!(report["diagnostics"][0]["priority"], "medium");
}
