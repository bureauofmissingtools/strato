//! Follow concrete factory receivers and values returned by worker calls.
use strato_core::{AnalysisOptions, analyze_path_with_options};

fn paths(source: &str) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("main.py"), source).unwrap();
    let mut options = AnalysisOptions::defaults();
    options.group_by_site = false;
    let result = analyze_path_with_options(dir.path(), &options).unwrap();
    let mut paths = result
        .report
        .diagnostics
        .iter()
        .map(|hit| {
            hit.chain
                .iter()
                .map(|link| link.function.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>();
    paths.sort();
    paths
}

#[test]
fn class_factory_respects_binding_and_overrides() {
    let hits = paths(
        r"
import subprocess
class Worker:
    def __init__(self, source):
        self.process = self.spawn(source)
    def spawn(self, source):
        return subprocess.Popen(source)

class Player(Worker):
    def __init__(self, source):
        super().__init__(source)
    @classmethod
    async def load(factory, source):
        return factory(source)
    @classmethod
    async def other(cls, factory):
        cls = factory
        return cls('other')
    @staticmethod
    async def unknown(cls):
        return cls('other')

class Memory(Player):
    def __init__(self, source): pass
class Live(Player): pass
class Quiet(Player):
    def spawn(self, source): pass

class Disabled:
    def __init__(self, enabled):
        if enabled:
            subprocess.run(['disabled'])
    @classmethod
    async def open(cls):
        return cls(False)

async def good(): return await Memory.load('memory')
async def bad(): return await Player.load('file')
async def quiet(): return await Quiet.load('other')
async def inherited(): return await Live.load('file')
open_player = Player.load
open_memory = Memory.load
async def alias(): return await open_player('file')
async def memory_alias(): return await open_memory('memory')
",
    );
    assert_eq!(
        hits,
        ["alias", "bad", "inherited"].map(|name| format!(
            "{name} Player.load Player.__init__ Worker.__init__ Worker.spawn subprocess.Popen"
        ))
    );
}

#[test]
fn class_factories_require_a_direct_route_to_the_return() {
    let hits = paths(
        r"
import time
class Client:
    def __init__(self, name):
        time.sleep(1)
    @classmethod
    async def guarded(cls, name):
        if not name:
            raise ValueError()
        return cls(name)
    @classmethod
    async def branch(cls, name):
        if name:
            return cls(name)
        else:
            return None
    @classmethod
    async def indirect(cls, channel):
        async with channel:
            result = request()
        name = result.name
        return cls(name)

async def request():
    return None
",
    );
    assert_eq!(
        hits,
        [
            "Client.branch Client.__init__ time.sleep",
            "Client.guarded Client.__init__ time.sleep",
        ]
    );
}

#[test]
fn only_known_path_results_cross_a_worker_boundary() {
    let hits = paths(
        r"
import anyio
import anyio.to_thread
from pathlib import Path

class Directory:
    def listing(self) -> list[Path]:
        return list(Path('.').glob('*'))
    async def read(self):
        files = await anyio.to_thread.run_sync(self.listing)
        return [f for f in files if f.is_file()]
    async def lazy(self):
        files = await anyio.to_thread.run_sync(self.listing)
        return [f.glob('*') for f in files]
    async def consumed(self):
        files = await anyio.to_thread.run_sync(self.listing)
        return [list(f.glob('*')) for f in files]
    async def unknown(self, worker):
        files = await worker.run_sync(self.listing)
        return [f for f in files if f.is_file()]
    async def ambiguous(self, other):
        import anyio
        if other:
            import replacement as anyio
        files = await anyio.to_thread.run_sync(self.listing)
        return [f for f in files if f.is_file()]
    async def rebound(self, worker):
        import anyio
        anyio = worker
        files = await anyio.to_thread.run_sync(self.listing)
        return [f for f in files if f.is_file()]

class Other:
    def is_file(self): return True
def objects() -> list[Other]:
    return [Other()]
async def custom():
    files = await anyio.to_thread.run_sync(objects)
    return [f for f in files if f.is_file()]
",
    );
    assert_eq!(
        hits,
        [
            "Directory.consumed pathlib.Path.glob",
            "Directory.read pathlib.Path.is_file"
        ]
    );
}

#[test]
fn unpacked_factory_result_requires_the_correct_slot_and_callback() {
    let hits = paths(
        r"import os
class Session: pass
class Process(Session):
    async def redirect(self):
        os.stat('output')
class Memory(Session):
    async def redirect(self):
        pass
class Channel:
    async def create(self, factory):
        self.session = factory()
        return self.session
class Connection:
    async def pair(self, factory) -> tuple[Channel, Session]:
        channel = Channel()
        result = await channel.create(factory)
        return channel, result
    async def other(self, factory) -> tuple[Channel, Session]:
        channel = Channel()
        result = await channel.create(Memory)
        return channel, result
    async def start(self):
        channel, result = await self.pair(Process)
        await result.redirect()
    async def wrong_slot(self):
        result, other = await self.pair(Process)
        await result.redirect()
    async def inactive(self):
        channel, result = await self.pair(Process)
        result.redirect()
    async def ignored(self):
        channel, result = await self.other(Process)
        await result.redirect()
    async def quiet(self):
        channel, result = await self.pair(Memory)
        await result.redirect()
",
    );
    assert_eq!(hits, ["Connection.start Process.redirect os.stat",]);
}

#[test]
fn nested_factory_returns_an_inherited_method_with_its_defaults() {
    let source = r#"import os
class Base: pass
class Process(Base):
    async def redirect(self, close=True):
        if not close:
            os.stat("only-when-kept")
        os.stat("always")
class Transport(Process):
    def __init__(self, protocol): pass
class Channel:
    async def create(self, factory):
        self.session = factory()
        return self.session
class Connection:
    async def pair(self, factory) -> tuple[Channel, Base]:
        channel = Channel()
        result = await channel.create(factory)
        return channel, result
    async def start(self, protocol):
        def make():
            "A plain factory."
            return Transport(protocol)
        _, session = await self.pair(make)
        await session.redirect()
"#;
    let path = "Connection.start Process.redirect os.stat";
    let routes = |src: &str| {
        paths(src)
            .into_iter()
            .filter(|s| s.starts_with("Connection.start "))
            .collect::<Vec<_>>()
    };
    assert_eq!(routes(source), [path]);
    assert_eq!(
        routes(&source.replace("session.redirect()", "session.redirect(False)")),
        [path, path]
    );
    for changed in [
        source.replace("def make():", "@protocol\n        def make():"),
        source.replace("def make():", "async def make():"),
        source.replace("def make():", "def make(x=1):"),
        source.replace(
            "return Transport(protocol)",
            "if protocol: return Base()\n            return Transport(protocol)",
        ),
        source.replace(
            "channel = Channel()",
            "if factory: return Channel(), Base()\n        channel = Channel()",
        ),
        source.replace(
            "self.session = factory()",
            "if factory: return Base()\n        self.session = factory()",
        ),
        source.replace(
            "return self.session",
            "if factory: self.session = Base()\n        return self.session",
        ),
    ] {
        assert!(routes(&changed).is_empty(), "{changed}");
    }
}
