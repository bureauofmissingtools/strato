//! Each route must use only the receiver that actually reached the read.
use std::fs;
use strato_core::{AnalysisOptions, analyze_impact, analyze_path_with_options};
use tempfile::TempDir;

const PAYLOAD: &str = r"
import os, time
class Payload:
    @property
    def size(self): return 0
    def read(self): return None
class File(Payload):
    @property
    def size(self): return os.fstat(1).st_size
    def read(self): time.sleep(1)
class Reader(File): pass
class Buffer(File):
    @property
    def size(self): return 10
    def read(self): return None
";

fn project(source: &str) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("pyproject.toml"), "[tool.strato]\n").unwrap();
    fs::write(dir.path().join("payload.py"), PAYLOAD).unwrap();
    fs::write(dir.path().join("main.py"), source).unwrap();
    dir
}

fn options() -> AnalysisOptions {
    AnalysisOptions {
        group_by_site: false,
        ..AnalysisOptions::defaults()
    }
}

fn paths(dir: &TempDir) -> Vec<String> {
    let output = analyze_path_with_options(dir.path(), &options()).unwrap();
    assert!(
        output.report.warnings.is_empty(),
        "{:?}",
        output.report.warnings
    );
    let mut paths = output
        .report
        .diagnostics
        .into_iter()
        .map(|d| {
            let entry = &d.chain[0].function;
            let terminal = &d.chain.last().unwrap().function;
            format!("{entry} {terminal}")
        })
        .collect::<Vec<_>>();
    paths.sort();
    paths
}

#[test]
fn routes_per_instance_across_modules_aliases_awaits_and_overrides() {
    let dir = project(
        r"
from payload import Payload, Reader as Disk, Buffer
class Response:
    def __init__(self, body: Payload):
        self.body = body
    def inspect(self):
        saved = self.body
        saved.read()
        return saved.size
    async def send(self):
        return self.inspect()
async def relay(value):
    response = Response(body=value)
    alias = response
    return await alias.send()
async def file(): return await relay(Disk())
async def memory(): return await relay(Buffer())
async def unknown(value: Payload): return await relay(value)
async def inline(): return await Response(Disk()).send()
async def direct(): return Response(Disk()).body.size
",
    );
    assert_eq!(
        paths(&dir),
        [
            "direct os.fstat",
            "file os.fstat",
            "file time.sleep",
            "inline os.fstat",
            "inline time.sleep"
        ]
    );
    let impact = analyze_impact(
        &[dir.path()],
        &options(),
        &["payload.py:9".into(), "payload.py:10".into()],
    )
    .unwrap();
    assert_eq!(impact.summary.entries, 3);
    assert_eq!(impact.summary.findings, 5);
    assert_eq!(impact.plan[0].remaining, 2);
    assert_eq!(impact.plan[1].cleared, 3);
}

#[test]
fn mutations_invalidate_the_allocation_through_other_names() {
    let dir = project(
        r"
from payload import File, Buffer, Payload
class Response:
    def __init__(self, body: Payload):
        self.body = body
    async def send(self): return self.body.size
async def changed():
    r = Response(Buffer())
    other = r
    other.body = File()
    await r.send()
async def reset():
    r = Response(File())
    r.body = Buffer()
    await r.send()
async def conditional(flag):
    r = Response(File())
    if flag: r.body = Buffer()
    await r.send()
async def replaced(value):
    r = Response(File())
    r.body = value
    await r.send()
async def deleted():
    r = Response(File())
    del r.body
    await r.send()
async def escaped(fn):
    r = Response(File())
    fn(r)
    await r.send()
async def separate():
    first = Response(File())
    second = Response(Buffer())
    second.body = Buffer()
    await first.send()
",
    );
    assert_eq!(paths(&dir), ["changed os.fstat", "separate os.fstat"]);
}

#[test]
fn preserves_declared_target_only_when_no_override_is_proven() {
    let dir = project(
        r"
from payload import File, Buffer
def inspect(x: File):
    x.read()
    return x.size
async def fallback(x: File): return inspect(x)
async def actual(): return inspect(File())
async def safe(): return inspect(Buffer())
",
    );
    assert_eq!(
        paths(&dir),
        [
            "actual os.fstat",
            "actual time.sleep",
            "fallback os.fstat",
            "fallback time.sleep"
        ]
    );
}

#[test]
fn follows_untagged_fields_through_helpers_and_respects_call_mode() {
    let dir = project(
        r"
from payload import File, Buffer
import asyncio, time
class Reader(File):
    async def slow(self): time.sleep(2)
class Box:
    def __init__(self, value):
        self.value = value
    async def send(self):
        self.value.slow()
        await self.value.slow()
        return inspect(self.value)
def inspect(x):
    return x.size
async def file(): return await Box(Reader()).send()
async def unknown(x): return await Box(x).send()
async def protected(): return await asyncio.to_thread(inspect,Reader())
",
    );
    assert_eq!(paths(&dir), ["file os.fstat", "file time.sleep"]);
}

#[test]
fn does_not_invent_a_registry_mapping_or_follow_an_unrelated_class() {
    let dir = project(
        r"
from payload import File, Buffer, Payload
class Box:
    def __init__(self, value: Payload): self.item=value
    async def send(self): return self.item.size
async def concrete(): await Box(File()).send()
async def registry(mapping, x): await Box(mapping.get(x)).send()
async def opaque(value: Payload): await Box(value).send()
async def buffered(): await Box(Buffer()).send()
",
    );
    assert_eq!(paths(&dir), ["concrete os.fstat"]);
}

#[test]
fn nested_and_recursive_forwarding_terminates() {
    let dir = project(
        r"
from payload import File, Buffer
class Box:
    def __init__(self, value): self.value=value
def outer(box, flag):
    if flag: return outer(Box(box), flag)
    return box.value.value.size
async def file(flag): return outer(Box(Box(File())),flag)
async def memory(flag): return outer(Box(Box(Buffer())),flag)
",
    );
    assert_eq!(paths(&dir), ["file os.fstat"]);
}

#[test]
fn a_local_call_cannot_lend_its_receiver_to_an_unknown_caller_in_another_module() {
    let dir = project(
        r"
from lib import measure
async def elsewhere(unknown): return measure(unknown)
",
    );
    fs::write(
        dir.path().join("lib.py"),
        r"
from payload import File
def measure(x):
    x.read()
    return x.size
async def known(): return measure(File())
",
    )
    .unwrap();
    assert_eq!(paths(&dir), ["known os.fstat", "known time.sleep"]);
}

#[test]
fn guard_on_an_abstract_field_checks_the_actual_argument() {
    let dir = project(
        r"
from abc import ABC, abstractmethod
import time
class Part(ABC):
    @property
    @abstractmethod
    def size(self): ...
class Disk(Part):
    @property
    def size(self): time.sleep(1)
class Buffer(Part):
    @property
    def size(self): return 0
class Holder:
    def __init__(self, *, body: Part):
        self.body: Part = body
    def check(self):
        if not isinstance(self.body, Buffer):
            time.sleep(2)
        return self.body.size
async def slow(): Holder(body=Disk()).check()
async def fast(): Holder(body=Buffer()).check()
",
    );
    assert_eq!(paths(&dir), ["slow time.sleep", "slow time.sleep"]);
}

#[test]
fn a_local_copy_keeps_the_value_from_the_time_of_the_read() {
    let dir = project(
        r"
from payload import File, Buffer, Payload
class Holder:
    def __init__(self,x: Payload): self.body=x
async def old_file():
    r=Holder(File())
    saved=r.body
    r.body=Buffer()
    return saved.size
async def old_buffer():
    r=Holder(Buffer())
    saved=r.body
    r.body=File()
    return saved.size
",
    );
    assert_eq!(paths(&dir), ["old_file os.fstat"]);
}

#[test]
fn overridden_methods_forward_their_own_parameter_names_and_guards() {
    let dir = project(
        r"
from payload import File, Payload, Buffer
import time
class Sender:
    def send(self, item): pass
class Stream(Sender):
    def send(this, data):
        if isinstance(data, Buffer): return
        time.sleep(1)
def write(sender: Sender, value: Payload):
    sender.send(value)
async def file(): write(Stream(), File())
async def memory(): write(Stream(), Buffer())
async def unknown_sender(sender: Sender): write(sender, File())
",
    );
    assert_eq!(paths(&dir), ["file time.sleep"]);
}

#[test]
fn a_getter_can_forward_its_own_instance_fields() {
    let dir = project(
        r"
from payload import File, Buffer, Payload
class Response:
    def __init__(self, body: Payload):
        self.body=body
    @property
    def length(self): return self.body.size
def inspect(response: Response): return response.length
async def file(): return inspect(Response(File()))
async def buffer(): return inspect(Response(Buffer()))
",
    );
    assert_eq!(paths(&dir), ["file os.fstat"]);
}

#[test]
fn coverage_distinguishes_a_fully_resolved_method_from_a_partial_resolution() {
    let source = r"
from payload import File, Buffer
def run(value): value.read()
async def disk(): run(File())
async def memory(): run(Buffer())
";
    for (suffix, expected) in [("", 0), ("async def unknown(value): run(value)", 1)] {
        let dir = project(&format!("{source}{suffix}\n"));
        let result = analyze_path_with_options(dir.path(), &options()).unwrap();
        assert_eq!(result.unresolved_calls, expected);
        assert_eq!(paths(&dir), ["disk time.sleep"]);
    }
}

#[test]
fn overriding_methods_choose_their_own_defaults_and_execution_mode() {
    let dir = project(
        r"
import time
class Worker:
    def read(self): time.sleep(1)
class Later(Worker):
    async def read(self): pass
class Optional(Worker):
    def read(self, blocking=False):
        if blocking: time.sleep(2)
def invoke(x: Worker): x.read()
def request(x: Worker): x.read(blocking=True)
async def active(): invoke(Worker())
async def deferred(): invoke(Later())
async def disabled(): invoke(Optional())
async def enabled(): request(Optional())
",
    );
    assert_eq!(paths(&dir), ["active time.sleep", "enabled time.sleep"]);
}

#[test]
fn inherited_abstract_hook_only_applies_to_the_inherited_entry() {
    let dir = project(
        r"
from abc import ABC, abstractmethod
import time
class Reader(ABC):
    async def read(self): self.load()
    @abstractmethod
    def load(self): ...
class File(Reader):
    def load(self): time.sleep(1)
class Memory(Reader):
    def load(self): pass
class Replaced(Reader):
    async def read(self): pass
    def load(self): time.sleep(2)
async def safe(): await Memory().read()
async def unknown(r: Reader): await r.read()
",
    );
    let mut opts = options();
    opts.public_api = true;
    let output = analyze_path_with_options(dir.path(), &opts).unwrap();
    let paths = output
        .report
        .diagnostics
        .iter()
        .map(|d| {
            d.chain
                .iter()
                .map(|s| s.function.as_str())
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    assert_eq!(paths, [vec!["Reader.read", "File.load", "time.sleep"]]);
}

#[test]
fn fallback_requires_missing_field_and_binds_literal_name() {
    let dir = project(
        r"
import time
class Config:
    flag = False
    def __init__(self): self.cache = {}
    def __getattr__(self, name):
        if name != 'safe': time.sleep(1)
async def missing(): return Config().option
async def guarded(): return Config().safe
async def present(): return Config().flag
async def instance(): return Config().cache
async def assigned(x):
    c = Config()
    c.option = x
    return c.option
async def unknown(c): return c.option
",
    );
    assert_eq!(paths(&dir), ["missing time.sleep"]);
}

#[test]
fn inherited_async_method_uses_the_subclass_initializer() {
    let dir = project(
        r"
try:
    import redis
except ImportError:
    redis = None
class Source:
    def __init__(self): self.client = None
    async def sizes(self, keys):
        return sum(self.client.llen(k) for k in keys)
class Remote(Source):
    def __init__(self):
        super().__init__()
        self.client = self.make()
    def make(self):
        return redis.Redis()
class Local(Source):
    def __init__(self):
        self.client = self.make()
        self.client = []
    def make(self):
        return redis.Redis()
async def other(keys): return await Local().sizes(keys)
",
    );
    let mut opts = options();
    opts.public_api = true;
    let output = analyze_path_with_options(dir.path(), &opts).unwrap();
    let paths = output
        .report
        .diagnostics
        .iter()
        .map(|d| {
            d.chain
                .iter()
                .map(|s| s.function.as_str())
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    assert_eq!(paths, [vec!["Source.sizes", "redis.Redis.llen"]]);
}

#[test]
fn external_ancestor_keeps_concrete_inherited_dispatch_separate_from_ancestry() {
    let dir = project(
        r"
import time
from plugin_base import Plugin
class Parent(Plugin):
    def check(self): time.sleep(1)
    async def run(self): self.check()
class Middle(Parent): pass
class Safe(Middle):
    def check(self): pass
class Unsafe(Middle):
    def check(self): open('local')
class Magic(Middle):
    def __new__(cls): return Middle()
    def check(self): pass
async def direct(): await Parent().run()
async def safe():
    obj = Safe()
    await obj.run()
async def unsafe(): await Unsafe().run()
async def dynamic(): await Magic().run()
async def annotated(obj: Safe): await obj.run()
",
    );
    let report = analyze_path_with_options(dir.path(), &options())
        .unwrap()
        .report;
    assert_eq!(report.warnings.len(), 1);
    assert!(report.warnings[0].message.contains("plugin_base"));
    let mut found: Vec<_> = report
        .diagnostics
        .iter()
        .map(|d| {
            (
                d.chain[0].function.as_str(),
                d.chain.last().unwrap().function.as_str(),
            )
        })
        .collect();
    found.sort_unstable();
    assert_eq!(
        found,
        [
            ("annotated", "time.sleep"),
            ("direct", "time.sleep"),
            ("dynamic", "time.sleep"),
            ("unsafe", "builtins.open"),
        ]
    );
}

#[test]
fn initial_interface_receiver_applies_only_before_replacement() {
    let dir = project(
        r"
import time
class Handler:
    async def run(self): raise NotImplementedError()
class Disk(Handler):
    async def run(self): time.sleep(1)
class Empty(Handler):
    async def run(self): pass
class Client:
    def __init__(self):
        self.handler: Handler = Disk()
    async def request(self):
        await self.handler.run()
        self.handler = Empty()
        await self.handler.run()
class Changed:
    def __init__(self):
        self.handler: Handler = Disk()
    async def request(self):
        self.handler = Empty()
        await self.handler.run()
async def unknown(handler: Handler):
    await handler.run()
",
    );
    assert_eq!(paths(&dir), ["Client.request time.sleep"]);
}

#[test]
fn queued_dispatch_requires_the_same_list_and_returned_slot() {
    let dir = project(
        r"
import time
class Handler:
    async def run(self): raise NotImplementedError()
class Disk(Handler):
    async def run(self): time.sleep(1)
class Job:
    def assign(self, handler):
        self.handler = handler
    async def wait(self) -> Handler:
        return self.handler
class Pool:
    def __init__(self):
        self.queue = []
        self.other = []
    def make(self) -> Handler:
        return Disk()
    def dispatch(self):
        for item in self.queue:
            work = self.make()
            item.assign(work)
    async def submit(self):
        job = Job()
        self.queue.append(job)
        self.dispatch()
        work = await job.wait()
        await work.run()
    async def unrelated(self):
        job = Job()
        self.other.append(job)
        self.dispatch()
        work = await job.wait()
        await work.run()
",
    );
    assert_eq!(paths(&dir), ["Pool.submit time.sleep"]);
}

#[test]
fn tuple_or_stream_needs_the_unmodified_disk_argument() {
    let dir = project(
        r"
from io import BytesIO
from typing import BinaryIO
class Part:
    handle: BinaryIO
    def __init__(self, value):
        if isinstance(value, tuple):
            _, stream = value
        else:
            stream = value
        self.handle = stream
    def drain(self):
        self.handle.seek(0)
        return self.handle.read(1024)
class Rebound(Part):
    def __init__(self, value):
        if isinstance(value, tuple):
            _, stream = value
        else:
            stream = value
        stream = BytesIO()
        self.handle = stream
async def render(path, other):
    with open(path, 'rb') as source:
        Part(source).drain()
        Rebound(source).drain()
    Part(BytesIO()).drain()
    Part(other).drain()
",
    );
    assert_eq!(
        paths(&dir),
        [
            "render builtins.open",
            "render io.BufferedReader.read",
            "render io.BufferedReader.seek",
        ]
    );
}

#[test]
fn queued_dispatch_does_not_reuse_discarded_or_impossible_results() {
    let dir = project(
        r"
import time
class Handler:
    async def run(self): raise NotImplementedError()
class Disk(Handler):
    async def run(self): time.sleep(1)
class Memory(Handler):
    async def run(self): pass
class Job:
    def assign(self, handler):
        self.handler = handler
    def replace(self, handler):
        handler = Memory()
        self.handler = handler
    async def wait(self) -> Handler:
        return self.handler
class Pool:
    def __init__(self):
        self.queue = []
    def make(self) -> Handler:
        return Disk()
    def choose(self, disk=False) -> Handler:
        if disk: return Disk()
        return Memory()
    def dispatch(self):
        for item in self.queue:
            item.assign(self.make())
    def discarded(self):
        for item in self.queue:
            item.replace(self.make())
    def disabled(self):
        for item in self.queue:
            item.assign(self.choose(False))
    async def live(self):
        job = Job()
        self.queue.append(job)
        self.dispatch()
        work = await job.wait()
        await work.run()
    async def rebound(self):
        job = Job()
        self.queue.append(job)
        self.discarded()
        work = await job.wait()
        await work.run()
    async def overwritten(self):
        job = Job()
        self.queue.append(job)
        self.dispatch()
        job.assign(Memory())
        work = await job.wait()
        await work.run()
    async def fixed(self):
        job = Job()
        self.queue.append(job)
        self.disabled()
        work = await job.wait()
        await work.run()
",
    );
    assert_eq!(paths(&dir), ["Pool.live time.sleep"]);
}

#[test]
fn implicit_async_iteration_and_yield_from_require_consumption() {
    let dir = project(
        r"
import time
class Feed:
    async def __aiter__(self):
        for item in self.chunks():
            yield item
    def chunks(self):
        yield from self.read()
    def read(self):
        time.sleep(1)
        yield 42
class Quiet(Feed):
    async def __aiter__(self):
        yield 42
async def consume():
    async for item in Feed():
        pass
async def skip(unknown: Feed):
    Feed()
    Feed().chunks()
    async for item in Quiet():
        pass
    async for item in unknown:
        pass
",
    );
    let results = paths(&dir);
    assert!(
        results.iter().any(|r| r == "consume time.sleep"),
        "{results:?}"
    );
    assert!(
        !results.iter().any(|r| r.starts_with("skip ")),
        "{results:?}"
    );
}

#[test]
fn wrapped_mapping_value_must_reach_the_file_slot() {
    let dir = project(
        r"
from typing import BinaryIO
from io import BytesIO
class Part:
    handle: BinaryIO
    def __init__(self, value):
        if isinstance(value, tuple):
            _, stream = value
        else:
            stream = value
        self.handle = stream
    def read(self):
        self.handle.seek(0)
        yield self.handle.read(16)
class Feed:
    def __init__(self, mapping):
        self.parts = list(self.wrap(mapping))
    def wrap(self, mapping):
        entries = mapping.items()
        for key, value in entries:
            yield Part(value=value)
    async def __aiter__(self):
        for part in self.parts:
            for data in part.read():
                yield data
class Replaced(Feed):
    def __init__(self, mapping):
        self.parts = list(self.wrap(mapping))
    def wrap(self, mapping):
        entries = mapping.items()
        for key, value in entries:
            yield Part(value=BytesIO())
class Cleared(Feed):
    def __init__(self, mapping):
        mapping.clear()
        self.parts = list(self.wrap(mapping))
    def wrap(self, mapping):
        entries = mapping.items()
        for key, value in entries:
            yield Part(value=value)
async def disk(path):
    with open(path, 'rb') as source:
        async for chunk in Feed({'upload': source}):
            pass
async def memory(path):
    with open(path, 'rb') as source:
        async for chunk in Replaced({'upload': source}):
            pass
        async for chunk in Cleared({'upload': source}):
            pass
",
    );
    assert_eq!(
        paths(&dir),
        [
            "disk builtins.open",
            "disk io.BufferedReader.read",
            "disk io.BufferedReader.seek",
            "memory builtins.open"
        ]
    );
}
