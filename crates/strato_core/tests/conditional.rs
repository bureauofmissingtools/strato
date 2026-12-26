//! Exercise the resolver, graph, caller-specific predicates and policy together.
use std::{fs, path::PathBuf};
use strato_core::{AnalysisOptions, AnalysisOutput, analyze_impact, analyze_path_with_options};
use tempfile::TempDir;

fn project(source: &str) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("app.py"), source).unwrap();
    dir
}

fn install(dir: &TempDir) -> PathBuf {
    let env = dir.path().join(".venv");
    let site = env.join(if cfg!(windows) {
        "Lib/site-packages"
    } else {
        "lib/python3.11/site-packages"
    });
    fs::create_dir_all(site.join("sdk")).unwrap();
    fs::write(
        env.join("pyvenv.cfg"),
        "home = /mock-python/bin\nversion = 3.11.2\ninclude-system-site-packages = false\n",
    )
    .unwrap();
    site
}

fn scan(dir: &TempDir) -> AnalysisOutput {
    let output = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults()).unwrap();
    assert!(
        output.report.warnings.is_empty(),
        "{:?}",
        output.report.warnings
    );
    output
}

fn callers(output: &AnalysisOutput) -> Vec<String> {
    let mut actual = output
        .report
        .diagnostics
        .iter()
        .map(|d| format!("{} {:?}", d.chain[0].function, d.confidence.level))
        .collect::<Vec<_>>();
    actual.sort();
    actual
}

const CALLERS: &str = r"
from queue import Queue
async def poll(q: Queue): return take(q,False)
async def direct(q: Queue): return q.get(block=False)
async def consume(q: Queue): return take(q)
async def dynamic(q: Queue, wait): return take(q,wait)
async def inverted(q: Queue): return peek(q,True)
async def inverted_wait(q: Queue): return peek(q,False)
def peek(q: Queue, peek): return take(q,wait=not peek)
";
const TAKE: &str = r"
from queue import Queue
def take(q: Queue, wait=True): return inner(q,wait)
def inner(q: Queue, value): return q.get(block=value)
";

#[test]
fn same_results_in_project_and_installed_code() {
    for dependency in [false, true] {
        let body = if dependency {
            "from sdk import take"
        } else {
            TAKE
        };
        let dir = project(&format!("{body}\n{CALLERS}"));
        if dependency {
            let site = install(&dir);
            fs::write(site.join("sdk/__init__.py"), "from .reader import take\n").unwrap();
            fs::write(
                site.join("sdk/reader.py"),
                format!("{TAKE}\nimport time\nasync def unused(): time.sleep(1)\n"),
            )
            .unwrap();
        }
        let first = scan(&dir);
        assert_eq!(
            callers(&first),
            ["consume High", "dynamic Conditional", "inverted_wait High"]
        );
        if dependency {
            assert_eq!(first.source_files, 1);
            assert!(first.report.diagnostics.iter().all(|d| {
                d.primary_location.file == "app.py"
                    && d.chain
                        .iter()
                        .any(|link| !link.is_first_party && link.function == "sdk.reader.take")
            }));
        }
        fs::write(
            dir.path().join("pyproject.toml"),
            "[tool.strato]\ncache_enabled=true\n",
        )
        .unwrap();
        let opts = AnalysisOptions::defaults();
        for _ in 0..2 {
            let next = analyze_path_with_options(dir.path(), &opts).unwrap();
            assert_eq!(next.report.to_json_value(), first.report.to_json_value());
        }
        let impact = analyze_impact(&[dir.path()], &opts, &[]).unwrap();
        assert_eq!(impact.summary.findings, 3);
        assert!(
            impact
                .helpers
                .iter()
                .all(|h| !h.location.contains("site-packages"))
        );
    }
}

#[test]
fn waits_have_separate_predicates_and_data_slots() {
    let dir = project(
        r"
from queue import Queue
from threading import Event, Lock
from concurrent.futures import Future
def work(q: Queue, event: Event, lock: Lock, f: Future, wait, seconds):
    event.wait(seconds)
    lock.acquire(blocking=wait)
    f.result(timeout=seconds)
    q.put(0, wait)
    q.get(True,seconds)
async def poll(q,e,l,f): work(q,e,l,f,False,0.0)
async def wait(q,e,l,f): work(q,e,l,f,True,0.1)
async def timeout(q,e,l,f): work(q,e,l,f,False,None)
async def spread(q:Queue, kw): q.get(**kw)
async def data(q:Queue): q.put(0)
async def unbound(q:Queue): Queue.put(q,0)
async def unbound_poll(q:Queue): Queue.get(q,False)
",
    );
    assert_eq!(
        callers(&scan(&dir)),
        [
            "data High",
            "spread Conditional",
            "timeout High",
            "timeout High",
            "timeout High",
            "unbound High",
            "wait High",
            "wait High",
            "wait High",
            "wait High",
            "wait High"
        ]
    );
}

#[test]
fn guards_and_unconditional_work_survive_separately() {
    let dir = project(
        r#"
from queue import Queue
import time, asyncio
def helper(q:Queue, mode, wait):
    if mode == "poll": return
    if mode != "dry" and wait is not None:
        q.get(block=wait)
    time.sleep(1)
async def dry(q): helper(q,"dry",True)
async def waiting(q): helper(q,"normal",True)
async def eager(q:Queue): await asyncio.to_thread(print,q.get())
async def offloaded(q): await asyncio.to_thread(helper,q,"normal",True)
async def safe(q): helper(q,"poll",True)
async def unknown(q): q.get()
async def mutated(q: Queue,wait):
    wait = True
    q.get(block=wait)
"#,
    );
    assert_eq!(
        callers(&scan(&dir)),
        [
            "dry High",
            "eager High",
            "mutated High",
            "waiting High",
            "waiting High"
        ]
    );
}

const RULE: &str = r#"
[[rules]]
name="sdk.Client.take"
reason="Native IPC"
unless={wait=false}
"#;

#[test]
fn dependency_annotations_and_versioned_files_are_optional() {
    let dir = project(
        r"
from sdk import Client
async def poll(c:Client): c.take(False)
async def consume(c:Client): c.take()
async def dynamic(c:Client,v): c.take(v)
async def declared(c:Client): c.flush()
",
    );
    let site = install(&dir);
    fs::write(site.join("sdk/__init__.pyi"),"class Client:\n    def take(self, wait: bool = True) -> bytes: ...\n    # strato: blocking -- Disk buffer\n    def flush(self) -> None: ...\n").unwrap();
    let sidecar = site.join("sdk/_strato.toml");
    fs::write(&sidecar, format!("schema=1\n{RULE}")).unwrap();
    let expected = ["consume High", "declared High", "dynamic Conditional"];
    let result = scan(&dir);
    assert_eq!(callers(&result), expected);
    assert!(
        result
            .report
            .diagnostics
            .iter()
            .any(|d| d.help.contains("Disk buffer"))
    );
    assert!(
        result
            .report
            .diagnostics
            .iter()
            .any(|d| d.help.contains("Native IPC"))
    );
    for invalid in [
        "schema=99",
        "schema=1\n[[rules]]\nname='unrelated.Client.flush'",
    ] {
        fs::write(&sidecar, invalid).unwrap();
        let report = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults()).unwrap();
        assert_eq!(callers(&report), ["declared High"]);
        assert_eq!(report.report.warnings.len(), 1);
    }
    fs::remove_file(sidecar).unwrap();
    let info = site.join("sdk-1.0.dist-info");
    fs::create_dir(&info).unwrap();
    fs::write(info.join("METADATA"), "Name: sdk\nVersion: 1.0\n").unwrap();
    fs::write(
        dir.path().join("pyproject.toml"),
        "[tool.strato.blocking]\nlibrary_files=['rules.toml']\n",
    )
    .unwrap();
    let file = dir.path().join("rules.toml");
    fs::write(
        &file,
        format!("schema=1\ndistribution='sdk'\nversion='1.0'\n{RULE}"),
    )
    .unwrap();
    assert_eq!(callers(&scan(&dir)), expected);
    fs::write(
        &file,
        format!("schema=1\ndistribution='sdk'\nversion='2.0'\n{RULE}"),
    )
    .unwrap();
    let report = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults()).unwrap();
    assert_eq!(callers(&report), ["declared High"]);
    assert_eq!(report.report.warnings.len(), 1);
    fs::write(file, "schema=1").unwrap();
    assert!(analyze_path_with_options(dir.path(), &AnalysisOptions::defaults()).is_err());
}

#[test]
fn project_declarations_keep_source_paths_and_reasons() {
    let dir = project(
        r#"
from strato import blocking
import time
@blocking(reason="Native operation")
def fetch(): pass
def take(wait=True): time.sleep(1)
def fast(): pass
async def run(): fetch()
async def poll(): take(False)
async def normal(): take()
async def configured(): fast()
"#,
    );
    fs::write(
        dir.path().join("pyproject.toml"),
        r#"
[tool.strato.blocking]
add=["app.fast"]
[[tool.strato.blocking.rules]]
name="app.take"
unless={wait=false}
"#,
    )
    .unwrap();
    let result = scan(&dir);
    assert_eq!(
        callers(&result),
        [
            "configured High",
            "normal High",
            "normal High",
            "poll High",
            "run High"
        ]
    );
    assert!(
        result
            .report
            .diagnostics
            .iter()
            .any(|d| d.help.contains("Native operation"))
    );
}

#[test]
fn disjunction_and_guarded_recursion_use_each_callers_inputs() {
    let dir = project(
        r"
import time
def fetch(mode, flag):
    if mode == 'disk' or flag:
        time.sleep(1)
    elif mode == 'retry':
        fetch('disk', False)
async def cold(): fetch('retry', False)
async def hot(): fetch('ram',False)
async def external(mode): fetch(mode,False)
",
    );
    let report = scan(&dir);
    assert_eq!(callers(&report), ["cold High", "external Conditional"]);
}

#[test]
fn package_cannot_hide_a_real_wait_or_create_an_entry() {
    let dir = project("from sdk import read\nasync def poll(): read(False)\n");
    let site = install(&dir);
    fs::write(
        site.join("sdk/__init__.py"),
        r"
import time
from strato import non_blocking
@non_blocking
def read(wait=True):
    time.sleep(1)  # noqa: STRATO002
async def unrelated(): time.sleep(2)
",
    )
    .unwrap();
    fs::write(
        site.join("sdk/_strato.toml"),
        "schema=1\n[[rules]]\nname='sdk.read'\nunless={wait=false}\n",
    )
    .unwrap();
    let result = scan(&dir);
    assert_eq!(callers(&result), ["poll High"]);
    assert_eq!(result.coverage.waived, 0);
}

#[test]
fn newly_discovered_dependency_precedes_queued_files_at_the_budget_limit() {
    use std::fmt::Write;
    let mut source = String::from("import sdk.first\n");
    for index in 0..47 {
        writeln!(source, "import sdk.task{index:02}").unwrap();
    }
    source.push_str("async def main():\n    sdk.first.run()\n");
    for index in 0..47 {
        writeln!(source, "    sdk.task{index:02}.run()").unwrap();
    }
    let dir = project(&source);
    let site = install(&dir);
    let sdk = site.join("sdk");
    fs::write(sdk.join("__init__.py"), "").unwrap();
    fs::write(
        sdk.join("first.py"),
        "from sdk import early\ndef run(): early.wait()\n",
    )
    .unwrap();
    fs::write(
        sdk.join("early.py"),
        "import time\ndef wait(): time.sleep(1)\n",
    )
    .unwrap();
    for index in 0..47 {
        fs::write(sdk.join(format!("task{index:02}.py")), "def run(): pass\n").unwrap();
    }
    // The last queued module can be prefetched before first.py discovers
    // early.py. Its child must not leak warnings, coverage or findings.
    let late = site.join("late_sdk");
    fs::create_dir(&late).unwrap();
    fs::write(
        late.join("__init__.py"),
        "import time\ndef wait(): time.sleep(2)\n",
    )
    .unwrap();
    fs::write(late.join("_strato.toml"), "schema=99").unwrap();
    fs::write(
        sdk.join("task46.py"),
        "import late_sdk\ndef run(): late_sdk.wait()\n",
    )
    .unwrap();
    let output = scan(&dir);
    assert_eq!(output.coverage.dependency_files.len(), 48);
    assert!(output.coverage.dependency_files.contains("sdk/early.py"));
    assert!(output.coverage.dependency_files.contains("sdk/task45.py"));
    assert_eq!(
        output.coverage.skipped["site-packages/sdk/task46.py"],
        "Dependency analysis budget reached"
    );
    assert_eq!(output.report.diagnostics.len(), 1);
    assert!(
        !output
            .coverage
            .dependency_files
            .contains("late_sdk/__init__.py")
    );

    // The same live session must admit the child after the calling edit
    // frees capacity, then stop reporting it when the edit is reverted.
    let mut session = strato_core::AnalysisSession::default();
    let mut inspect = || {
        strato_core::impact::check_in_session(
            Some(&mut session),
            &[dir.path()],
            &AnalysisOptions::defaults(),
            |_| std::collections::BTreeSet::new(),
        )
        .unwrap()
        .0
    };
    assert_eq!(inspect(), output);
    let app = dir.path().join("app.py");
    fs::write(&app, source.replace("    sdk.first.run()\n", "")).unwrap();
    let edited = inspect();
    assert!(
        edited
            .coverage
            .dependency_files
            .contains("late_sdk/__init__.py")
    );
    assert_eq!(edited.report.warnings.len(), 1);
    assert_eq!(edited.report.diagnostics.len(), 1);
    assert_eq!(
        edited,
        analyze_path_with_options(dir.path(), &AnalysisOptions::defaults()).unwrap()
    );
    fs::write(app, source).unwrap();
    assert_eq!(inspect(), output);
}
