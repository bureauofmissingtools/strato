//! Prove the file backing of a stream separately on every invocation.
use strato_core::{AnalysisOptions, analyze_path_with_options};

fn operations(source: &str) -> Vec<(usize, String)> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("main.py"), source).unwrap();
    let options = AnalysisOptions {
        group_by_site: false,
        ..AnalysisOptions::defaults()
    };
    let result = analyze_path_with_options(dir.path(), &options).unwrap();
    let mut hits = result
        .report
        .diagnostics
        .into_iter()
        .map(|d| {
            (
                d.terminal_location.line,
                d.chain.last().unwrap().function.clone(),
            )
        })
        .collect::<Vec<_>>();
    hits.sort();
    hits
}

#[test]
fn parser_calls_need_a_file_in_the_correct_argument_position() {
    let hits = operations(
        r"import io, json, yaml
async def parse(file, uncertain):
    with open('input') as source:
        json.load(source)
        yaml.load(stream=source)
        yaml.safe_load(source)
        json.dump(source, io.StringIO())
        yaml.dump(source)
        yaml.safe_dump(source, stream=io.StringIO())
    output = open('output', 'w')
    json.dump({}, fp=output)
    yaml.dump({}, output)
    yaml.safe_dump({}, stream=output)
    json.load(io.BytesIO())
    yaml.safe_load('in memory')
    json.load(file)
    if uncertain: output = io.StringIO()
    yaml.dump({}, output)
",
    );
    assert_eq!(
        hits,
        [
            (3, "builtins.open".to_owned()),
            (4, "json.load".to_owned()),
            (5, "yaml.load".to_owned()),
            (6, "yaml.safe_load".to_owned()),
            (10, "builtins.open".to_owned()),
            (11, "json.dump".to_owned()),
            (12, "yaml.dump".to_owned()),
            (13, "yaml.safe_dump".to_owned()),
        ]
    );
}

#[test]
fn stream_origin_follows_parameters_but_does_not_leak_to_other_callers() {
    let hits = operations(
        r"import io, json
from typing import BinaryIO
def decode(src: BinaryIO):
    json.load(src)
    src.read()
def helper(handle):
    decode(handle)
async def disk():
    with open('input', 'rb') as f:
        helper(f)
        f.read(0)
async def memory(other: BinaryIO):
    helper(io.BytesIO())
    helper(other)
",
    );
    assert_eq!(
        hits,
        [
            (4, "json.load".to_owned()),
            (5, "io.BufferedReader.read".to_owned()),
            (9, "builtins.open".to_owned()),
        ]
    );
}

#[test]
fn a_read_only_lookahead_preserves_file_origin_without_flagging_a_buffered_prefix() {
    let hits = operations(
        r"import io
from typing import BinaryIO, cast
class Reader:
    def __init__(self, handle: BinaryIO):
        self.handle = handle
    def peek(self):
        return cast(io.BufferedReader, self.handle).peek(5)
    def consume(self):
        if self.peek().startswith(b'HEAD:'):
            self.handle.read(5)
        return self.handle.read()
async def run():
    with open('data', 'rb') as data:
        Reader(data).consume()
    Reader(io.BytesIO()).consume()
",
    );
    assert_eq!(
        hits.iter().filter(|(line, _)| *line == 7).count(),
        1,
        "{hits:?}"
    );
    assert_eq!(
        hits.iter().filter(|(line, _)| *line == 11).count(),
        1,
        "{hits:?}"
    );
    assert!(
        hits.iter()
            .any(|(line, name)| *line == 11 && name == "io.BufferedReader.read"),
        "{hits:?}"
    );
    assert!(!hits.iter().any(|(line, _)| *line == 10), "{hits:?}");
}

#[test]
fn a_mutating_lookahead_invalidates_the_file() {
    let hits = operations(
        r"import io
from typing import BinaryIO
class Reader:
    handle: BinaryIO
    def __init__(self, handle: BinaryIO):
        self.handle = handle
    def peek(self):
        self.handle = io.BytesIO()
        return True
    def consume(self):
        if self.peek():
            return self.handle.read()
async def run():
    with open('data', 'rb') as data:
        Reader(data).consume()
",
    );
    assert_eq!(hits, [(14, "builtins.open".to_owned())]);
}

#[test]
fn passing_a_parser_as_a_callback_does_not_prove_file_io() {
    let hits = operations(
        r"import json, io
def apply(fn, value): return fn(value)
async def memory(): return apply(json.load, io.StringIO())
",
    );
    assert!(hits.is_empty(), "{hits:?}");
}

#[test]
fn only_unmodified_subprocess_pipes_are_buffered_readers() {
    let hits = operations(
        r"import io, subprocess
from subprocess import Popen, PIPE
async def worker(command):
    child = Popen(command, stdout=PIPE, stderr=subprocess.PIPE)
    child.wait()
    child.stdout.read()
    child.stderr.read(0)
    child.stderr.read()
    child.stdout = io.BytesIO()
    child.stdout.read()
    subprocess.Popen(command).stdout.read()
    child = Popen(command, stdout=PIPE, bufsize=0)
    child.stdout.read()
",
    );
    let reads = hits
        .iter()
        .filter(|(_, name)| {
            name.rsplit_once('.')
                .is_some_and(|(_, method)| method == "read")
        })
        .map(|h| h.0)
        .collect::<Vec<_>>();
    assert_eq!(reads, [6, 8], "{hits:?}");
}

#[test]
fn closing_the_result_of_an_offloaded_open_runs_inline() {
    let hits = operations(
        r"import asyncio, io
from typing import IO, cast, Callable
class Scheduler:
    loop: asyncio.AbstractEventLoop
    def run(self, fn: Callable, *args) -> asyncio.Future:
        task = self.loop.run_in_executor(None, fn, *args)
        return task
    def ignore(self, fn: Callable, *args) -> asyncio.Future:
        return self.loop.run_in_executor(None, io.BytesIO)
async def task(pool: Scheduler, cond, name):
    reader: IO[bytes]
    if cond:
        reader = await pool.run(open, name, 'rb')
    else:
        reader = cast(IO[bytes], io.BytesIO())
    reader.close()
    other = await pool.ignore(open, name, 'rb')
    other.close()
    data = await asyncio.to_thread(open, name, 'rb')
    data.close()
",
    );
    assert_eq!(
        hits,
        [
            (16, "io.BufferedReader.close".into()),
            (20, "io.BufferedReader.close".into())
        ]
    );
}

#[test]
fn path_properties_follow_a_single_lookup_but_not_arbitrary_methods() {
    let hits = operations(
        r"from pathlib import Path
class Root:
    @property
    def directory(self):
        return Path('data')
class Item(Root):
    @classmethod
    def find(cls, key):
        return items.get(key)
class Virtual:
    def mkdir(self): pass
class Other(Root):
    @property
    def directory(self):
        return Virtual()
items: dict[str, Item] = {}
async def run(item: Item, other: Other):
    item.directory.mkdir()
    other.directory.mkdir()
    result = Item.find('key')
    if result:
        result.directory.mkdir()
",
    );
    assert_eq!(
        hits,
        [
            (18, "pathlib.Path.mkdir".into()),
            (22, "pathlib.Path.mkdir".into())
        ]
    );
}

#[test]
fn path_join_accepts_only_a_variant_of_the_same_path() {
    let hits = operations(
        r"from pathlib import Path
class Item:
    @property
    def directory(self):
        return Path('data')
async def inspect(item: Item, other, flag):
    entry = item.directory / 'record'
    if flag:
        entry = entry.with_suffix('.json')
    entry.stat()
    entry = item.directory / 'new'
    if flag:
        entry = other.with_suffix('.yaml')
    entry.stat()
",
    );
    assert_eq!(hits, [(10, "pathlib.Path.stat".into())]);
}

#[test]
fn only_a_table_of_unbuffered_files_supplies_raw_io_to_a_cast() {
    let hits = operations(
        r"import io, inspect
from typing import IO, cast
class Backend:
    def open_file(self, path):
        return open(path, 'r+b', buffering=0)
    def operate(self, file: object):
        file = cast(IO[bytes], file)
        file.seek(123)
        file.read(0)
        file.read(8)
        file.write(b'abc')
class Handles:
    def __init__(self, backend: Backend):
        self.backend = backend
        self.files: dict[str,object] = {}
        self.memory: dict[str,object] = {}
    async def put(self, path):
        value = self.backend.open_file(path)
        if inspect.isawaitable(value):
            value = await value
        self.files[path] = value
        self.memory[path] = io.BytesIO()
    async def use(self, path):
        f = self.files.get(path)
        if f:
            self.backend.operate(f)
    async def other(self, path, unknown):
        f = self.memory.get(path)
        self.backend.operate(f)
        self.backend.operate(unknown)
        self.backend.operate(io.BytesIO())
",
    );
    assert_eq!(
        hits,
        [
            (5, "builtins.open".into()),
            (8, "io.FileIO.seek".into()),
            (10, "io.FileIO.read".into()),
            (11, "io.FileIO.write".into()),
        ]
    );
}

#[test]
fn exit_stack_returns_the_entered_file_only_for_a_known_manager() {
    let hits = operations(
        r"from contextlib import ExitStack as Stack
import io, json
class Custom:
    def enter_context(self, arg):
        return io.StringIO()
async def read():
    with Stack() as stack:
        first = stack.enter_context(open('input'))
        json.load(first)
        memory = stack.enter_context(io.StringIO())
        json.load(memory)
        other = Custom().enter_context(open('input'))
        json.load(other)
        first = memory
        json.load(first)
",
    );
    assert_eq!(
        hits,
        [
            (8, "builtins.open".into()),
            (9, "json.load".into()),
            (12, "builtins.open".into()),
        ]
    );
}

#[test]
fn path_or_stream_fallback_is_specific_to_the_caller_and_argument() {
    let hits = operations(
        r"from contextlib import ExitStack
import io, json
def load(src):
    with ExitStack() as stack:
        if not hasattr(src, 'read'):
            src = stack.enter_context(open(src))
        return json.load(fp=src)
def save(dst):
    with ExitStack() as stack:
        if not hasattr(dst, 'write'):
            dst = stack.enter_context(open(dst, 'w'))
        json.dump({}, dst)
async def disk():
    load('jobs.json')
    save('jobs.json')
async def memory():
    load(io.StringIO())
    save(io.StringIO())
async def unrelated(src, other):
    with ExitStack() as stack:
        if not hasattr(src, 'read'):
            src = stack.enter_context(open(src))
        return json.load(other)
class Buffer:
    def read(self):
        return '{}'
async def custom():
    load(Buffer())
async def existing():
    with open('existing') as src:
        load(src)
class Input:
    def __fspath__(self):
        return 'data.json'
async def path_like():
    load(Input())
",
    );
    assert_eq!(
        hits,
        [
            (6, "builtins.open".into()),
            (6, "builtins.open".into()),
            (7, "json.load".into()),
            (7, "json.load".into()),
            (7, "json.load".into()),
            (11, "builtins.open".into()),
            (12, "json.dump".into()),
            (22, "builtins.open".into()),
            (30, "builtins.open".into()),
        ]
    );
}

#[test]
fn rebinding_during_argument_evaluation_cancels_the_guarded_stream() {
    let hits = operations(
        r"from contextlib import ExitStack
import io, json
async def save(dst):
    with ExitStack() as stack:
        if not hasattr(dst, 'write'):
            dst = stack.enter_context(open(dst, 'w'))
        json.dump((dst := io.StringIO()).getvalue(), dst)
",
    );
    assert_eq!(hits, [(6, "builtins.open".into())]);
}

#[test]
fn unknown_writes_and_invalid_factories_cannot_prove_a_file() {
    let source = r"import io
from typing import IO, cast
def save(f):
    f = cast(IO[bytes], f)
    f.write(b'data')
class Registry:
    def __init__(self):
        self.data = {}
    def create(self, path):
        return open(path, 'wb', buffering=0)
    async def store(self, path, other):
        result = self.create(path)
        self.data[path] = result
    async def read(self, path):
        f = self.data.get (path)
        save(f)
";
    let writes = |source: &str| {
        operations(source)
            .into_iter()
            .filter(|(_, name)| name == "io.FileIO.write")
            .count()
    };
    assert_eq!(writes(source), 1);
    for mutation in [
        "if path: self.data[path] = io.BytesIO()",
        "self.data.update({path: io.BytesIO()})",
        "other(self.data)",
        "self.data = other",
    ] {
        let changed = source.replace(
            "self.data[path] = result",
            &format!("self.data[path] = result\n        {mutation}"),
        );
        assert_eq!(writes(&changed), 0, "{mutation}");
    }
    for changed in [
        source.replace("'wb', ", ""),
        source.replace("'wb'", "'w'"),
        source.replace(
            "return open",
            "if path: return io.BytesIO()\n        return open",
        ),
        source.replace(
            "self.data[path] = result",
            "if path: result = await other()\n        self.data[path] = result",
        ),
    ] {
        assert_eq!(writes(&changed), 0, "{changed}");
    }
}
