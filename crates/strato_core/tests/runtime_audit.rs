//! End-to-end regressions for execution paths observed in the pipeline audit.
use std::fs;
use strato_core::{AnalysisOptions, analyze_path_with_options};

fn handlers(files: &[(&str, &str)], version: &str) -> Vec<String> {
    let root = tempfile::tempdir().unwrap();
    for &(name, source) in files {
        fs::write(root.path().join(name), source).unwrap();
    }
    let out = analyze_path_with_options(
        root.path(),
        &AnalysisOptions {
            python_version: Some(version.to_owned()),
            ..AnalysisOptions::defaults()
        },
    )
    .unwrap();
    assert!(out.report.warnings.is_empty(), "{:?}", out.report.warnings);
    let mut actual = out
        .report
        .diagnostics
        .iter()
        .map(|d| d.chain[0].function.clone())
        .collect::<Vec<_>>();
    actual.sort_unstable();
    actual
}

fn assert_handlers(source: &str, expected: &[&str]) {
    assert_eq!(handlers(&[("main.py", source)], "3.12"), expected);
}

#[test]
fn both_polarities_of_type_checking_use_runtime_reachability() {
    assert_handlers(
        r"
import time
import typing as t
from typing import TYPE_CHECKING as static_only
async def positive():
    if static_only: time.sleep(1)
    else: time.sleep(2)
async def negative():
    if not t.TYPE_CHECKING: time.sleep(1)
async def safe():
    if not static_only: return
    else: time.sleep(1)
",
        &["negative", "positive"],
    );
}

#[test]
fn postponed_local_and_eager_annotations_are_distinct() {
    let source = r"
import time
def schema():
    time.sleep(1)
    return int
async def anno():
    def nested(x: schema()): return x
async def local():
    x: schema()
async def default():
    def nested(x=schema()): return x
";
    assert_handlers(source, &["anno", "default"]);
    assert_handlers(
        &format!("from __future__ import annotations\n{source}"),
        &["default"],
    );
    assert_eq!(handlers(&[("main.py", source)], "3.14"), ["default"]);
}

#[test]
fn decorator_protocol_and_generator_wrappers_execute_only_on_consumption() {
    assert_handlers(
        r"
from contextlib import contextmanager
import time
@contextmanager
def transaction():
    time.sleep(1)
    yield
    time.sleep(2)
def rows():
    time.sleep(3)
    yield 1
async def context():
    with transaction(): pass
async def delayed():
    data = enumerate(rows())
    return list(data)
async def branch():
    data = rows()
    if isinstance(data, bytes):
        data = [data]
    for row in data: pass
async def unpack(): return [*rows()]
async def advanced(): return next(iter(rows()))
async def safe():
    return transaction(), rows(), iter(rows()), enumerate(rows())
",
        &[
            "advanced", "branch", "context", "context", "delayed", "unpack",
        ],
    );
}

#[test]
fn callbacks_respect_defaults_overrides_lazy_consumers_and_offloading() {
    assert_handlers(
        r"
import asyncio, time
def invoke(cb=time.sleep): return cb(1)
def key(value): time.sleep(1); return value
class FakeLoop:
    def call_soon(self, callback): pass
async def default(): invoke()
async def sorted_key(): return sorted([2,1],key=key)
async def mapped(): return list(map(time.sleep,[1]))
async def scheduled(): asyncio.get_running_loop().call_soon(key, 1)
async def delayed(loop: asyncio.AbstractEventLoop): loop.call_later(1,key,1)
async def safe():
    invoke(print)
    invoke(cb=print)
    sorted([], key=key)
    list(map(key, []))
    FakeLoop().call_soon(key)
    await asyncio.to_thread(key,1)
    return map(time.sleep,[1])
",
        &["default", "delayed", "mapped", "scheduled", "sorted_key"],
    );
}

#[test]
fn constructors_execute_new_and_generated_post_init() {
    assert_handlers(
        r"
import time
from dataclasses import dataclass
class Resource:
    def __new__(cls):
        time.sleep(1)
        return super().__new__(cls)
@dataclass
class Generated:
    def __post_init__(self): time.sleep(1)
@dataclass(init=False)
class Without:
    def __post_init__(self): time.sleep(1)
@dataclass
class Explicit:
    def __init__(self): pass
    def __post_init__(self): time.sleep(1)
async def allocate(): Resource()
async def initialize(): Generated()
async def safe(): Without(); Explicit()
",
        &["allocate", "initialize"],
    );
}

#[test]
fn branches_are_conditioned_on_values_at_the_call_site() {
    assert_handlers(
        r"
import time
def load(block=True):
    if block: time.sleep(1)
def forward(flag): load(flag)
def send(data=None):
    if data is not None and data != 'ok':
        time.sleep(2)
class Stream: pass
class Request:
    def __init__(self,stream=None,data=None):
        if stream is None:
            send(data=data)
async def safe():
    load(False)
    forward(False)
    stream = Stream()
    Request(stream=stream,data='x')
    Request(stream=Stream(),data='x')
    Request()
async def unsafe(): load()
async def request(): Request(data='x')
async def maybe(flag): load(flag)
",
        &["maybe", "request", "unsafe"],
    );
}

#[test]
fn nonblocking_mode_requires_a_matching_receiver_and_dominating_assignment() {
    assert_handlers(
        r"
import socket
class Waker:
    def __init__(self):
        self.r,self.w = socket.socketpair()
        self.w.setblocking(False)
    def wake(self):
        try: self.w.send(b'x')
        except BlockingIOError: pass
async def safe(s: socket.socket):
    s.setblocking(False)
    Waker().wake()
    return s.recv(1)
async def other(s: socket.socket, t:socket.socket):
    s.setblocking(False)
    return t.recv(1)
async def reset(s:socket.socket):
    s.settimeout(0)
    s.setblocking(True)
    return s.recv(1)
async def conditional(s:socket.socket, flag):
    if flag: s.setblocking(False)
    return s.recv(1)
async def short_circuit(s:socket.socket, flag):
    flag and s.setblocking(False)
    return s.recv(1)
class Replaced:
    def __init__(self):
        self.w = socket.socket()
        self.w.setblocking(False)
        self.w = socket.socket()
    def wake(self):
        return self.w.send(b'x')
async def replaced(): Replaced().wake()
",
        &["conditional", "other", "replaced", "reset", "short_circuit"],
    );
}

#[test]
fn importing_a_local_module_can_execute_blocking_work() {
    let helper = "import time\ntime.sleep(1)\nif __name__ == '__main__': time.sleep(2)\n";
    assert_eq!(
        handlers(
            &[
                ("heavy.py", helper),
                ("main.py", "async def lazy(): import heavy\n")
            ],
            "3.12"
        ),
        ["lazy"]
    );
    assert_eq!(
        handlers(
            &[
                ("heavy.py", helper),
                (
                    "main.py",
                    "import heavy\nasync def cached(): import heavy\n"
                )
            ],
            "3.12"
        ),
        [] as [String; 0]
    );
}

#[test]
fn constructor_field_guards_require_an_unmodified_parameter() {
    assert_handlers(
        r"
import time
class Server:
    def __init__(self, ssl_options=None):
        self.ssl_options = ssl_options
        self.pending: list[int] = []
        self.running = False
        if self.ssl_options is not None and isinstance(self.ssl_options, dict):
            time.sleep(1)
class Child(Server):
    def __init__(self): super().__init__()
class Mutated:
    def __init__(self, flag=False):
        self.flag = flag
        self.flag = True
        if self.flag: time.sleep(1)
async def safe(): Child()
async def explicit(): Server({})
async def mutated(): Mutated()
",
        &["explicit", "mutated"],
    );
}

#[test]
fn property_dispatch_uses_a_concrete_receiver_without_guessing_subclasses() {
    assert_handlers(
        r"
import os
class Payload:
    @property
    def size(self): return None
class FilePayload(Payload):
    @property
    def size(self): return os.fstat(1).st_size
async def concrete(body: FilePayload): return body.size
async def narrowed(body: Payload):
    if isinstance(body, FilePayload): return body.size
async def unknown(body: Payload): return body.size
",
        &["concrete", "narrowed"],
    );
}

#[test]
fn missing_httpx_stubs_preserve_a_typed_field_receiver() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("main.py"),
        r#"
import httpx
class Service:
    def __init__(self, client: httpx.Client):
        self.client = client
    async def fetch(self): return self.client.get("url")
class Other:
    client: httpx.AsyncClient
    async def safe(self): return await self.client.get("url")
"#,
    )
    .unwrap();
    let out = analyze_path_with_options(root.path(), &AnalysisOptions::defaults()).unwrap();
    assert_eq!(out.report.diagnostics.len(), 1, "{:?}", out.report);
    assert_eq!(
        out.report.diagnostics[0].chain.last().unwrap().function,
        "httpx.Client.get"
    );
}

#[test]
fn numeric_address_flags_require_both_host_and_service_for_unknown_ports() {
    assert_handlers(
        r"
import socket as s
from socket import AI_NUMERICHOST as host_only, AI_NUMERICSERV as service_only
NUMERIC = s.AI_NUMERICHOST | s.AI_NUMERICSERV
async def named(host, port):
    return s.getaddrinfo(host, port, flags=NUMERIC)
async def direct(host, port):
    return s.getaddrinfo(host, port, 0, 0, 0, service_only | host_only)
async def scoped_ip(host):
    return s.getaddrinfo(host, None, flags=s.AI_NUMERICHOST)
async def scoped_alias(host):
    return s.getaddrinfo(host, port=None, flags=host_only)
async def none_still_resolves(host):
    return s.getaddrinfo(host, None)
async def lookup_host(host, port):
    return s.getaddrinfo(host, port, flags=service_only)
async def lookup_service(host, port):
    return s.getaddrinfo(host, port, flags=host_only)
async def mask(host, port):
    return s.getaddrinfo(host, port, flags=host_only & service_only)
async def shadowed(host, port, service_only):
    return s.getaddrinfo(host, port, flags=host_only | service_only)
async def mixed(host, port, mode):
    flags = s.AI_NUMERICHOST | s.AI_NUMERICSERV
    if mode: flags = host_only
    return s.getaddrinfo(host, port, flags=flags)
",
        &[
            "lookup_host",
            "lookup_service",
            "mask",
            "mixed",
            "none_still_resolves",
            "shadowed",
        ],
    );
}
