//! End-to-end coverage for semantic identity across source, stubs and graph edges.

use std::fs;
use strato_core::{
    AnalysisOptions, analyze_path_with_options,
    reporter::{ErrorCode, Report},
};

fn analyze(files: &[(&str, &str)]) -> Report {
    let root = tempfile::tempdir().unwrap();
    for (path, source) in files {
        let path = root.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, source).unwrap();
    }
    analyze_path_with_options(root.path(), &AnalysisOptions::defaults())
        .unwrap()
        .report
}

#[test]
fn unused_class_cannot_capture_a_library_symbol() {
    let main = (
        "main.py",
        "import time\nasync def handler(): time.sleep(1)\n",
    );
    let baseline = analyze(&[main]);
    assert_eq!(baseline.diagnostics.len(), 1);
    assert_eq!(baseline.diagnostics[0].code, ErrorCode::Strato001);
    assert_eq!(baseline.diagnostics[0].chain[1].function, "time.sleep");
    for body in ["pass", "open('local')"] {
        let unrelated = format!("class time:\n    def sleep(self): {body}\n");
        assert_eq!(analyze(&[main, ("other.py", &unrelated)]), baseline);
    }
}

#[test]
fn a_local_module_named_like_a_library_only_inherits_explicit_rules() {
    let mut files = vec![
        (
            "main.py",
            "import requests\nasync def handler(): requests.get('example')\n",
        ),
        ("requests.py", "def get(key): return key\n"),
    ];
    assert_eq!(analyze(&files).diagnostics.as_slice(), []);
    files.push((
        "pyproject.toml",
        "[tool.strato.blocking]\nblocking_modules=['requests']\n",
    ));
    assert_eq!(analyze(&files).diagnostics.len(), 1);
}

#[test]
fn getter_setter_and_class_access_are_distinct_even_on_a_subclass() {
    let report = analyze(&[(
        "main.py",
        r"import time
from builtins import property as prop
class User:
    @prop
    def name(self): return 'Jane'
    @name.setter
    def name(self, value): time.sleep(1)
    @name.deleter
    def name(self): time.sleep(2)
class Child(User): pass
async def read(): return Child().name
async def descriptor(): return Child.name
async def write(): Child().name = 'Vik'
async def delete(): del Child().name
",
    )]);
    let hits = report.diagnostics;
    assert_eq!(hits.len(), 2, "{hits:#?}");
    for (hit, handler, line) in [(&hits[0], "write", 7), (&hits[1], "delete", 9)] {
        assert_eq!(hit.code, ErrorCode::Strato003);
        assert_eq!(hit.chain[0].function, handler);
        assert_eq!(hit.chain[1].line, Some(line));
        assert_eq!(hit.chain[1].function, "User.name");
    }
}

#[test]
fn only_resolved_descriptor_decorators_trigger_attribute_reads() {
    let report = analyze(&[(
        "main.py",
        r"import time
from functools import cached_property as cache
def property(f): return f
class User:
    @property
    def ordinary(self): time.sleep(1)
    @cache
    def lazy(self): time.sleep(2)
async def read(): return User().ordinary, User().lazy
",
    )]);
    assert_eq!(report.diagnostics.len(), 1, "{report:#?}");
    assert_eq!(report.diagnostics[0].chain[1].function, "User.lazy");
}

#[test]
fn redefining_a_function_does_not_mix_its_bodies_or_async_status() {
    let report = analyze(&[(
        "main.py",
        r"import time
def helper(): time.sleep(1)
def helper(): pass
def handler(): pass
async def handler():
    helper()
    time.sleep(2)
",
    )]);
    assert_eq!(report.diagnostics.len(), 1, "{report:#?}");
    let d = &report.diagnostics[0];
    assert_eq!(d.code, ErrorCode::Strato001);
    assert_eq!(d.chain[0].line, Some(5));
    assert_eq!(d.primary_location.line, 7);
}

#[test]
fn inherited_initializers_are_resolved_through_the_mro() {
    let report = analyze(&[(
        "main.py",
        r"import time
class Base:
    def __init__(self): time.sleep(1)
class Child(Base): pass
class Override(Base):
    def __init__(self): pass
async def safe(): Override()
async def blocking(): Child()
",
    )]);
    assert_eq!(report.diagnostics.len(), 1, "{report:#?}");
    assert_eq!(report.diagnostics[0].chain[0].function, "blocking");
    assert_eq!(report.diagnostics[0].chain[1].function, "Base.__init__");
}

#[test]
fn implementation_and_annotations_are_joined_without_analyzing_stub_bodies() {
    let main = (
        "main.py",
        "from client import read\nasync def handler(): read()\n",
    );
    let source = ("client.py", "import time\ndef read(): time.sleep(1)\n");
    let report = analyze(&[main, source, ("client.pyi", "def read() -> None: ...\n")]);
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(
        report.diagnostics[0].chain[1].file.as_deref(),
        Some("client.py")
    );
    assert_eq!(report.diagnostics[0].chain[2].function, "time.sleep");
    let safe = (
        "client.pyi",
        "from strato import non_blocking as fast\n@fast\ndef read() -> None: ...\n",
    );
    let rules = (
        "pyproject.toml",
        "[tool.strato.blocking]\nblocking_modules=['client']\n",
    );
    assert_eq!(
        analyze(&[main, source, safe, rules]).diagnostics.as_slice(),
        []
    );
    assert_eq!(analyze(&[main, safe, rules]).diagnostics.as_slice(), []);
}

#[test]
fn stub_annotation_identity_and_origin_use_the_resolved_module() {
    let main = (
        "main.py",
        "import client\nasync def handler(): client.read()\n",
    );
    let config = (
        "pyproject.toml",
        "[tool.strato]\nstub_paths=['declarations']\n",
    );
    let stub = "declarations/client.pyi";
    let report = analyze(&[
        main,
        config,
        (
            stub,
            "from strato import blocking as slow\n@slow\ndef read() -> None: ...\n",
        ),
    ]);
    assert_eq!(report.diagnostics.len(), 1);
    assert!(
        report.diagnostics[0]
            .related_locations
            .iter()
            .any(|l| l.file == stub && l.line == 3)
    );
    let unrelated = analyze(&[
        main,
        config,
        ("other.py", "def blocking(fn): return fn\n"),
        (
            stub,
            "from other import blocking\n@blocking\ndef read() -> None: ...\n",
        ),
    ]);
    assert_eq!(unrelated.diagnostics.as_slice(), []);
}

#[test]
fn stub_setter_does_not_taint_reads() {
    let report = analyze(&[
        (
            "main.py",
            "from client import User\nasync def read(u: User): return u.name\nasync def write(u: User): u.name='Jane'\n",
        ),
        (
            "client.pyi",
            "from strato import blocking\nclass User:\n    @property\n    def name(self) -> str: ...\n    @name.setter\n    @blocking\n    def name(self,value): ...\n",
        ),
    ]);
    assert_eq!(report.diagnostics.len(), 1, "{report:#?}");
    assert_eq!(report.diagnostics[0].chain[0].function, "write");
    assert!(
        report.diagnostics[0]
            .related_locations
            .iter()
            .any(|l| l.file == "client.pyi" && l.line == 7)
    );
}

#[test]
fn forwarding_modules_preserve_external_symbols_and_annotations() {
    let report = analyze(&[
        (
            "api.py",
            "from time import sleep as wait\nfrom strato import blocking as slow\n",
        ),
        (
            "main.py",
            "from api import slow, wait\n@slow\ndef work(): pass\nasync def handler():\n    work()\n    wait(1)\n",
        ),
    ]);
    assert!(report.warnings.is_empty(), "{report:#?}");
    assert_eq!(report.diagnostics.len(), 2);
    assert_eq!(report.diagnostics[0].chain[1].function, "work");
    assert_eq!(report.diagnostics[1].chain[1].function, "time.sleep");
}

#[test]
fn public_library_rules_apply_before_implementation_aliases() {
    let main = (
        "main.py",
        "import io, requests\nasync def handler():\n    io.open('test')\n    requests.get('example')\n    open('other')\n",
    );
    let report = analyze(&[main]);
    assert_eq!(report.diagnostics[0].chain[1].function, "io.open");
    assert_eq!(report.diagnostics[1].chain[1].function, "requests.get");
    let after = analyze(&[
        main,
        (
            "pyproject.toml",
            "[tool.strato.blocking]\nremove=['requests.get','io.open']\n",
        ),
    ]);
    assert_eq!(after.diagnostics.len(), 1);
    assert_eq!(after.diagnostics[0].chain[1].function, "builtins.open");
}

#[test]
fn missing_imported_symbols_warn_without_losing_known_siblings() {
    let report = analyze(&[(
        "main.py",
        "from time import sleep, missing\nasync def handler():\n    missing()\n    sleep(1)\n",
    )]);
    assert_eq!(report.warnings.len(), 1);
    assert_eq!(
        report.warnings[0].message,
        "Unresolvable import: time.missing"
    );
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(report.diagnostics[0].chain[1].function, "time.sleep");
}

#[test]
fn offloading_the_callback_preserves_synchronous_wrapper_setup() {
    let report = analyze(&[(
        "main.py",
        r"import time, asyncio
from strato import unblocker
@unblocker
def launch(f):
    time.sleep(1)
    return asyncio.to_thread(f)
def work(): time.sleep(2)
async def handler(): await launch(work)
",
    )]);
    assert_eq!(report.diagnostics.len(), 1, "{report:#?}");
    assert_eq!(report.diagnostics[0].chain[1].function, "launch");
    assert_eq!(report.diagnostics[0].primary_location.line, 5);
}

#[test]
fn stub_annotation_on_selected_source_retains_both_locations() {
    let report = analyze(&[
        (
            "main.py",
            "import client\nasync def handler(): client.read()\n",
        ),
        ("client.py", "def read(): pass\n"),
        (
            "client.pyi",
            "from strato import blocking\n@blocking\ndef read(): ...\n",
        ),
    ]);
    let hit = &report.diagnostics[0];
    assert_eq!(hit.chain[1].file.as_deref(), Some("client.py"));
    let stub = hit.related_locations.last().unwrap();
    assert_eq!((stub.file.as_str(), stub.line), ("client.pyi", 3));
    assert_eq!(
        stub.message,
        "client.read marked blocking with @blocking in stub"
    );
}

#[test]
fn unresolved_imports_remain_visible_even_when_an_api_is_modeled() {
    let main = (
        "main.py",
        "import custom_client_xyz\nasync def handler(): custom_client_xyz.get()\n",
    );
    let baseline = analyze(&[main]);
    assert_eq!(baseline.warnings.len(), 1);
    assert_eq!(baseline.diagnostics.as_slice(), []);
    let configured = analyze(&[
        main,
        (
            "pyproject.toml",
            "[tool.strato.blocking]\nblocking_modules=['custom_client_xyz']\n",
        ),
    ]);
    assert_eq!(configured.warnings, baseline.warnings);
    assert_eq!(configured.diagnostics.len(), 1);
}

#[test]
fn inherited_cached_property_executes_but_an_ordinary_method_reference_does_not() {
    let report = analyze(&[(
        "main.py",
        r"import time
from functools import cached_property as cached
class Base:
    @cached
    def content(self): time.sleep(1)
    def method(self): time.sleep(2)
class Child(Base): pass
async def read(child: Child): return child.method, child.content
",
    )]);
    assert_eq!(report.diagnostics.len(), 1, "{report:#?}");
    assert_eq!(report.diagnostics[0].chain[1].function, "Base.content");
}
