//! An instance table is evidence only when that instance performs the lookup.
use std::fs;
use strato_core::{AnalysisOptions, analyze_path_with_options};

#[test]
fn follows_only_startup_registrations_for_the_actual_registry_and_key() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("registry.py"),
        r"
from functools import lru_cache
DISK = 'file'
KEYS = [DISK, 'slow']
class Registry:
    def __init__(self):
        self.table = {}
    def add(self, key, maker):
        self.table[key] = maker
    def lookup(self, key):
        return self.table[key]
    def build(self, key):
        maker = self.lookup(key)
        return maker()

class Shared(Registry):
    def create(self, key):
        return self.cached(key)
    @lru_cache(maxsize=100)
    def cached(self, key):
        factory = self.lookup(key)
        return factory()
",
    )
    .unwrap();
    fs::write(
        dir.path().join("main.py"),
        r"
import time, os
from registry import Registry, Shared, KEYS
def disk(): return time.sleep(1)
def network(): return os.stat('hi')
def memory(): return 1
async def suspended(): time.sleep(2)
r = Registry()
s = Registry()
t = Shared()
r.add('file', disk)
r.add('safe', disk)
r.add('safe', memory)
r.add('async', network)
r.add('async', suspended)
s.add('file', memory)
def setup():
    for key in KEYS:
        t.add(key, disk)
    for key in []:
        r.add(key, network)
setup()
def unused(): r.add('bogus', network)
async def direct(): return r.build('file')
async def cached(): return t.create('file')
async def cached_safe(): return t.create('safe')
async def dynamic(key): return r.build(key)
async def other(): return s.build('file')
async def safe(): return r.build('safe')
async def unknown(r): return r.build('file')
",
    )
    .unwrap();
    let report = analyze_path_with_options(
        dir.path(),
        &AnalysisOptions {
            group_by_site: false,
            ..AnalysisOptions::defaults()
        },
    )
    .unwrap()
    .report;
    let mut found = report
        .diagnostics
        .iter()
        .map(|d| {
            format!(
                "{} {}",
                d.chain[0].function,
                d.chain.last().unwrap().function
            )
        })
        .collect::<Vec<_>>();
    found.sort();
    assert_eq!(
        found,
        [
            "cached time.sleep",
            "direct time.sleep",
            "dynamic time.sleep",
            "suspended time.sleep"
        ]
    );
}

#[test]
fn encoded_files_are_real_streams() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("main.py"),
        r"import codecs, io, yaml
async def encode():
    with codecs.open('out', mode='w', encoding='utf8') as output:
        yaml.dump({}, output)
    yaml.dump({}, io.StringIO())
",
    )
    .unwrap();
    let report = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults())
        .unwrap()
        .report;
    let mut ops = report
        .diagnostics
        .iter()
        .map(|d| d.chain.last().unwrap().function.as_str())
        .collect::<Vec<_>>();
    ops.sort_unstable();
    assert_eq!(ops, ["codecs.open", "yaml.dump"]);
}

#[test]
fn transformed_keys_still_require_an_input_and_a_concrete_dictionary() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("main.py"),
        r"import time
class Registry:
    def __init__(self):
        self.table = {}
    def add(self, key, factory):
        self.table[key] = factory
    def by_scheme(self, uri):
        scheme = uri.split(':')[0]
        try:
            factory = self.table[scheme]
        except KeyError:
            raise ValueError()
        return factory
    def by_default(self, uri):
        scheme = 'safe'
        try:
            factory = self.table[scheme]
        except KeyError:
            raise ValueError()
        return factory
    def load(self, uri):
        factory = self.by_scheme(uri)
        return factory()
    def default(self, uri):
        factory = self.by_default(uri)
        return factory()
class Custom:
    def __init__(self, table):
        self.table = table
    def add(self, key, factory):
        self.table[key] = factory
    def lookup(self, key):
        return self.table[key]
    def load(self, key):
        factory = self.lookup(key)
        return factory()
def disk(): return time.sleep(1)
def memory(): return 42
s = Registry()
s.add('disk', disk)
s.add('safe', memory)
t = Custom({})
t.add('disk', disk)
async def dynamic(uri): return s.load(uri)
async def fixed(uri): return s.default(uri)
async def custom(uri): return t.load(uri)
",
    )
    .unwrap();
    let report = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults())
        .unwrap()
        .report;
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(report.diagnostics[0].chain[0].function, "dynamic");
}

#[test]
fn eager_getter_only_primes_cached_factory_candidates() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("main.py"),
        r"
import time, os
from functools import lru_cache
class Registry:
    def __init__(self): self.builders = {}
    def register(self, key, fn): self.builders[key] = fn
    def lookup(self, key): return self.builders[key]
    @lru_cache(maxsize=32)
    def get(self, key):
        build = self.lookup(key)
        return build()
def make(): time.sleep(1)
registry = Registry()
registry.register('disk', make)
class Client:
    def __init__(self):
        self.store
    @property
    def store(self):
        os.stat('settings')
        return registry.get('disk')
    async def later(self):
        return self.store
async def cold(): Client()
",
    )
    .unwrap();
    let out = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults()).unwrap();
    let mut paths = out
        .report
        .diagnostics
        .iter()
        .map(|d| {
            (
                d.chain[0].function.as_str(),
                d.chain.last().unwrap().function.as_str(),
            )
        })
        .collect::<Vec<_>>();
    paths.sort_unstable();
    assert_eq!(
        paths,
        [
            ("Client.later", "os.stat"),
            ("cold", "os.stat"),
            ("cold", "time.sleep")
        ]
    );
}
