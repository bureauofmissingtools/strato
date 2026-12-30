//! End-to-end regressions for call-specific nominal type predicates.
use std::fs;
use strato_core::{AnalysisOptions, analyze_path_with_options};

fn assert_handlers(source: &str, expected: &[&str]) {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("main.py"), source).unwrap();
    fs::write(root.path().join("other.py"), "class Local: pass\n").unwrap();
    let result = analyze_path_with_options(root.path(), &AnalysisOptions::defaults()).unwrap();
    assert!(
        result.report.warnings.is_empty(),
        "{:?}",
        result.report.warnings
    );
    let diagnostics = result.report.diagnostics;
    let mut actual = diagnostics
        .iter()
        .map(|d| d.chain[0].function.as_str())
        .collect::<Vec<_>>();
    actual.sort_unstable();
    assert_eq!(actual, expected, "{diagnostics:#?}");
}

#[test]
fn follows_unmodified_arguments_and_distinguishes_class_identities() {
    assert_handlers(
        r"
from other import Local as Disk
import time
class Local: pass
class Remote: pass
class Both(Remote, Disk): pass
def handle(fs):
    if isinstance(fs, Disk):
        time.sleep(1)
def relay(dest):
    alias = dest
    handle(fs=alias)
async def local():
    relay(Disk())
async def remote():
    peer = Remote()
    relay(peer)
async def different():
    relay(Local())
async def child():
    relay(Both())
async def mixed():
    relay(Remote())
    relay(Disk())
async def unknown(peer: Remote):
    relay(peer)
",
        &["child", "local", "mixed", "unknown"],
    );
}

#[test]
fn guards_constructor_paths_for_in_memory_streams() {
    assert_handlers(
        r"
import io
from io import BytesIO as Buffer
class File:
    def __init__(self, fp):
        if isinstance(fp, io.IOBase):
            self.fp = fp
        else:
            self.fp = open(fp)
async def buffered():
    File(Buffer(b'abc'))
async def text():
    file = io.StringIO()
    File(fp=file)
async def disk():
    File('file.txt')
async def unknown(file):
    File(file)
",
        &["disk", "unknown"],
    );
}

#[test]
fn handles_negation_tuple_builtins_and_reassignments() {
    assert_handlers(
        r"
import time
def handle(item):
    if not isinstance(item, (str, int)):
        time.sleep(1)
async def number():
    handle(True)
async def text():
    handle('ok')
async def disk():
    handle(b'file')
async def changed(flag):
    stream = 'ok'
    if flag:
        stream = []
    handle(stream)
async def reassigned():
    stream = 'ok'
    stream = []
    handle(stream)
",
        &["changed", "disk", "reassigned"],
    );
}

#[test]
fn bound_receivers_require_a_concrete_instance() {
    assert_handlers(
        r"
import time
class Service:
    def run(self):
        if isinstance(self, Local):
            time.sleep(1)
class Local(Service): pass
async def remote():
    Service().run()
async def inherited():
    Local().run()
async def unknown(service: Service):
    service.run()
",
        &["inherited", "unknown"],
    );
}

#[test]
fn uncertain_checks_do_not_hide_blocking() {
    assert_handlers(
        r"
import time
class Disk: pass
class Remote: pass
class Meta(type):
    def __instancecheck__(cls, obj): return True
class Special(metaclass=Meta): pass
class Factory:
    def __new__(cls):
        return Disk()
def guard(item):
    if isinstance(item, Disk):
        time.sleep(1)
def dynamic(item):
    if isinstance(item, Special):
        time.sleep(1)
def reassigned(item):
    item = Disk()
    if isinstance(item, Disk):
        time.sleep(1)
def shadow(item):
    def isinstance(*args): return True
    if isinstance(item, Disk):
        time.sleep(1)
async def metaclass():
    dynamic(Remote())
async def special():
    guard(Factory())
async def change():
    reassigned(Remote())
async def shadowed():
    shadow(Remote())
",
        &["change", "metaclass", "shadowed", "special"],
    );
}

#[test]
fn preserves_unknowns_on_explicit_class_mutation_and_class_methods() {
    assert_handlers(
        r"
import time
class Disk: pass
class Remote:
    @classmethod
    def run(cls):
        if not isinstance(cls, Remote):
            time.sleep(1)
def copy(dest):
    fs = dest
    if isinstance(fs, Disk):
        time.sleep(1)
def update(dest):
    dest.__class__ = Disk
    copy(dest)
async def changed():
    fs = Remote()
    fs.__class__ = Disk
    copy(fs)
async def forwarded():
    update(Remote())
async def unchanged():
    copy(Remote())
async def class_method():
    Remote().run()
",
        &["changed", "class_method", "forwarded"],
    );
}

#[test]
fn follows_concrete_receivers_across_async_forwarders() {
    assert_handlers(
        r"
import time
class Local: pass
class Client:
    async def write(self, fs):
        if isinstance(fs, Local):
            time.sleep(1)
    async def copy(self):
        await self.write(self)
class Mixed(Client, Local): pass
async def remote():
    await Client().copy()
async def local():
    await Mixed().copy()
async def unknown(client: Client):
    await client.copy()
",
        &["local", "unknown"],
    );
}

#[test]
fn early_exit_conditions_end_at_the_enclosing_block() {
    assert_handlers(
        r"
import time
class Stream: pass
def save(fp):
    if isinstance(fp, Stream):
        return
    time.sleep(1)
def guarded(fp):
    if not isinstance(fp, Stream):
        raise ValueError()
    time.sleep(1)
def nested(fp, flag):
    if flag:
        if isinstance(fp, Stream):
            return
    time.sleep(1)
async def buffered():
    save(Stream())
async def invalid():
    guarded('path')
async def valid():
    guarded(Stream())
async def path():
    save('path')
async def after(flag):
    nested(Stream(), flag)
",
        &["after", "path", "valid"],
    );
}

#[test]
fn io_abc_membership_may_be_virtual() {
    assert_handlers(
        r"
import io, time
class Reader: pass
io.IOBase.register(Reader)
def read(source):
    if isinstance(source, io.IOBase):
        time.sleep(1)
def copy(source):
    if isinstance(source, (int, io.IOBase)):
        time.sleep(1)
async def registered():
    read(Reader())
async def combined():
    copy(Reader())
",
        &["combined", "registered"],
    );
}

#[test]
fn eager_comprehensions_forward_outer_arguments_but_not_loop_variables() {
    assert_handlers(
        r"
import os
def check(verify):
    if isinstance(verify, str):
        return os.path.isdir(verify)
class Client:
    def __init__(self, entries, verify=True):
        self.proxies = {key: check(verify=verify) for key in entries}
def shadow(entries, verify=True):
    return [check(verify) for verify in entries]
async def default():
    Client([1])
async def explicit():
    Client([1], 'ca')
async def unknown(value):
    Client([1], value)
async def shadowed():
    shadow(['ca'])
",
        &["explicit", "shadowed", "unknown"],
    );
}

#[test]
fn literal_identity_and_disjunctive_exits_are_call_specific() {
    assert_handlers(
        r"
import time
def run(path='', flag=False):
    if not path or flag is False: return
    elif isinstance(path, bytes): return
    time.sleep(1)
def uncertain(path, flag):
    if flag: pass
    elif path is None: return
    time.sleep(2)
def mutable(items):
    if items: return
    items.append(1)
    if items: time.sleep(3)
async def defaults(): run()
async def empty(): run('', True)
async def disabled(): run('x', False)
async def buffered(): run(b'x', True)
async def enabled(): run('x', True)
async def number(): run('x', 0)
async def unknown(x): run(x, True)
async def through(): uncertain(None, True)
async def changed(): mutable([])
",
        &["changed", "enabled", "number", "through", "unknown"],
    );
}

#[test]
fn property_guard_requires_exact_constructor_and_unmodified_field() {
    assert_handlers(
        r"
import time
class Config:
    def __init__(self, app, reload=False):
        self.app = app
        self.reload = reload
        self.configure()
        if self.should_reload:
            time.sleep(1)
    def configure(self):
        self.other = False
    @property
    def should_reload(self):
        return isinstance(self.app, str) and self.reload
class Override(Config):
    def __init__(self):
        super().__init__('x')
    @property
    def should_reload(self):
        return True
class Changed:
    def __init__(self, reload=False):
        self.reload = reload
        self.configure()
        if self.enabled: time.sleep(2)
    @property
    def enabled(self): return self.reload
    def configure(self): self.reload = True
class Escaped:
    def __init__(self, callback, reload=False):
        self.reload = reload
        callback(self)
        if self.enabled: time.sleep(3)
    @property
    def enabled(self): return self.reload
class Conditional:
    def __init__(self, flag, reload=False):
        self.reload = reload
        if flag: self.reload = True
        if self.enabled: time.sleep(4)
    @property
    def enabled(self): return self.reload
async def condition(flag): Conditional(flag)
async def escape(fn): Escaped(fn)
async def default(): Config('x')
async def explicit(): Config('x', True)
async def maybe(flag): Config('x', flag)
async def unknown(**kwargs): Config('x', **kwargs)
async def mutated(): Changed()
async def overridden(): Override()
",
        &[
            "condition",
            "escape",
            "explicit",
            "maybe",
            "mutated",
            "overridden",
            "unknown",
        ],
    );
}

#[test]
fn descriptor_excludes_socket_path_only_while_config_is_unchanged() {
    assert_handlers(
        r"
import os
class Config:
    def __init__(self, fd, uds):
        self.fd = fd
        self.uds = uds
def startup(config: Config):
    if config.fd is not None:
        return
    elif config.uds is not None:
        os.path.exists(config.uds)
def run(fd=None, uds=None):
    config = Config(fd, uds)
    startup(config)
def with_hook(hook, fd=None, uds=None):
    config = Config(fd, uds)
    hook(config)
    startup(config)
def switch(config):
    config.fd = None
    config.uds = 'changed.sock'
async def descriptor(): run(fd=0, uds='unused.sock')
async def unix_socket(): run(uds='active.sock')
async def neither(): run()
async def changed(): with_hook(switch, fd=7)
async def dynamic(hook): with_hook(hook, fd=7)
",
        &["changed", "dynamic", "unix_socket"],
    );
}

#[test]
fn constructor_fields_keep_immutable_default_and_supplied_values_until_escape() {
    assert_handlers(
        r"
import time
class Config:
    def __init__(self, filename=None, *, enabled=True):
        self.filename = filename
        self.enabled = enabled
        self.cache = False
    def check(self):
        if self.filename is None or not self.enabled or self.cache:
            return
        time.sleep(1)
async def default(): Config().check()
async def explicit(): Config('out', enabled=False).check()
async def enabled(): Config(filename='out').check()
async def spread(**kwargs): Config(**kwargs).check()
async def unknown(path): Config(path).check()
async def escaped(hook):
    item = Config()
    hook(item)
    item.check()
async def local():
    path = None
    Config(path).check()
async def mutated():
    item = Config()
    item.filename = 'out'
    item.check()
async def disabled():
    item = Config('out')
    item.enabled = False
    item.check()
",
        &["enabled", "escaped", "mutated", "spread", "unknown"],
    );
}

#[test]
fn exact_type_tests_preserve_subclass_and_unknown_paths() {
    assert_handlers(
        r"
import time
class Base: pass
class Child(Base): pass
def check(x):
    if type(x) is Base: return
    time.sleep(1)
def number(x):
    if type(x) is not int: time.sleep(1)
def custom(x):
    def type(value): return Base
    if type(x) is Base: time.sleep(1)
async def base(): check(Base())
async def subclass(): check(Child())
async def unknown(value: Base): check(value)
async def integer(): number(0)
async def boolean(): number(False)
async def shadowed(): custom(Child())
",
        &["boolean", "shadowed", "subclass", "unknown"],
    );
}

#[test]
fn conditional_expressions_keep_guard_and_coroutine_consumption_local() {
    assert_handlers(
        r"
import time
def read(documents=None):
    return documents if documents is not None else time.sleep(1)
def optionally(flag=True):
    return flag and time.sleep(2)
def unless(text):
    return text or time.sleep(3)
def nested(item):
    return isinstance(item, str) and (item or time.sleep(4))
def after(flag):
    flag and time.sleep(5)
    time.sleep(6)
async def worker(): time.sleep(7)
async def done(): pass
async def run(flag): await (worker() if flag else done())
async def supplied(): read({})
async def fallback(): read()
async def possible(data): read(data)
async def enabled(): optionally()
async def disabled(): optionally(False)
async def text(): unless('ok')
async def empty(): unless('')
async def binary(): nested(b'')
async def blank(): nested('')
async def later(): after(False)
async def skip(): await run(False)
async def wait(): await run(True)
",
        &[
            "blank", "empty", "enabled", "fallback", "later", "possible", "wait",
        ],
    );
}

#[test]
fn nested_field_aliases_can_mutate_an_initially_disabled_receiver() {
    assert_handlers(
        r"
import time
class Config:
    def __init__(self):
        self.enabled = False
    def save(self):
        if self.enabled: time.sleep(1)
class Wrapper:
    def __init__(self, value):
        self.value = value
def activate(config): config.enabled = True
async def direct():
    Config().save()
async def alias():
    wrapper = Wrapper(Config())
    value = wrapper.value
    value.enabled = True
    wrapper.value.save()
async def escape():
    wrapper = Wrapper(Config())
    activate(wrapper.value)
    wrapper.value.save()
",
        &["alias", "escape"],
    );
}

#[test]
fn guarded_normalization_can_change_only_callers_that_enter_it() {
    assert_handlers(
        r"
import time
def connect(address=None, resolve=True):
    if address and resolve:
        address = str(address)
    if address:
        time.sleep(1)

def lookup(key, client):
    if key.startswith('env/'):
        key = key.replace('env/', '')
    if key.startswith('file/'):
        time.sleep(2)
    return client.__class__.__name__

def overwrite(flag, key):
    if flag:
        key = 'file/user'
    if key.startswith('file/'):
        time.sleep(3)

async def omitted(): connect()
async def empty(): connect('')
async def direct(): connect('remote', False)
async def normalized(): connect('remote')
async def ordinary(): lookup('API_KEY', None)
async def prefixed(): lookup('file/key', None)
async def rewritten(): lookup('env/file/key', None)
async def unknown(key): lookup(key, None)
async def changed(): overwrite(True, 'ordinary')
async def untouched(): overwrite(False, 'ordinary')
async def may_change(flag): overwrite(flag, 'ordinary')
",
        &[
            "changed",
            "direct",
            "may_change",
            "normalized",
            "prefixed",
            "rewritten",
            "unknown",
        ],
    );
}

#[test]
fn defaults_are_resolved_where_declared_and_never_override_a_spread() {
    assert_handlers(
        r"
import time
MISSING = object()
def listen(flag=MISSING):
    if flag in (True, False):
        time.sleep(1)
async def omitted(): listen()
async def explicit(): listen(False)
async def numeric(): listen(1)
async def spread(options): listen(**options)
async def external(value): listen(value)
async def different(): listen(None)
def independent(key, fallback):
    if key.startswith('file/') or fallback:
        time.sleep(2)
async def alternate(): independent('plain', True)
async def no_fallback(): independent('plain', False)

def combined(flag, force):
    if flag in (True, False) or force:
        time.sleep(3)
async def forced(): combined(None, True)
async def selected(): combined(False, False)

def object(): return False
def shadowed(flag=object()):
    if flag in (True, False): time.sleep(4)
async def custom_factory(): shadowed()
",
        &[
            "alternate",
            "custom_factory",
            "explicit",
            "external",
            "forced",
            "numeric",
            "selected",
            "spread",
        ],
    );
}

#[test]
fn context_fields_apply_only_to_an_unmodified_self_returning_manager() {
    assert_handlers(
        r"
import time
class Manager:
    async def __aenter__(self) -> 'Server': return self
    async def __aexit__(self, *args): pass

class Server(Manager):
    def __init__(self, *, insecure=False, context=None, dump=None):
        super().__init__()
        self.insecure = insecure
        self.context = context
        self.dump = dump
    @staticmethod
    def configure(): pass
    def setup(self):
        context = self.context
        if context is None and not self.insecure:
            context = object()
        if context is not None:
            self.configure()
            time.sleep(1)
        if self.dump is not None:
            time.sleep(2)
    async def __call__(self):
        self.setup()
        yield 1

class Replacement(Server):
    async def __aenter__(self) -> Server: return Server(dump='x')

async def quiet():
    async with Server(insecure=True) as server:
        async for item in server(): pass
async def secure():
    async with Server() as server:
        async for item in server(): pass
async def supplied():
    async with Server(insecure=True, context=1) as server:
        async for item in server(): pass
async def dump():
    async with Server(insecure=True, dump='x') as server:
        async for item in server(): pass
async def changed():
    async with Server(insecure=True, dump='x') as server:
        server.insecure = False
        async for item in server(): pass
async def replaced():
    async with Replacement(insecure=True) as server:
        async for item in server(): pass
",
        &[
            "changed", "changed", "dump", "replaced", "replaced", "secure", "supplied",
        ],
    );
}

#[test]
fn current_thread_evidence_follows_inline_calls_only() {
    assert_handlers(
        r"import asyncio
from threading import get_ident as ident
from concurrent.futures import Future
captured = ident()
def by_id(owner, future: Future):
    if owner != ident():
        future.result()
def by_loop(loop, future: Future):
    if ident() == loop._thread_id:
        return
    future.result()
def relay(loop, f):
    by_loop(loop, f)
async def current(f):
    by_id(ident(), f)
async def running(f):
    loop = asyncio.get_running_loop()
    relay(loop, f)
async def local(f: Future):
    here = ident()
    if here != ident():
        f.result()
async def field(f):
    by_id(asyncio.get_running_loop()._thread_id, f)
async def different(f):
    relay(asyncio.new_event_loop(), f)
async def external_owner(other, f):
    by_id(other.loop_thread_id, f)
async def module_owner(f):
    by_id(captured, f)
async def unknown(loop, f):
    relay(loop, f)
async def equal(f: Future):
    if asyncio.get_running_loop()._thread_id == ident():
        f.result()
async def fake(threading, f):
    by_id(threading.get_ident(), f)
async def unrelated(f: Future):
    loop_thread_id = -1
    if loop_thread_id != ident():
        f.result()
",
        &[
            "different",
            "equal",
            "external_owner",
            "fake",
            "module_owner",
            "unknown",
            "unrelated",
        ],
    );
}

#[test]
fn a_defaulted_flag_still_constrains_a_continue_guard() {
    assert_handlers(
        r"
import time
def run(fast=None, fallback=False):
    if fast is None:
        fast = fallback
    for value in range(10):
        if fast or value == 0:
            continue
        time.sleep(1)
async def quick(): run(fast=True)
async def slow(): run(fast=False)
async def default(): run()
async def unknown(fast): run(fast)
",
        &["default", "slow", "unknown"],
    );
}

#[test]
fn keyword_spreads_keep_literal_guards_only_for_unchanged_keys() {
    assert_handlers(
        r"
import time
def write(path, text=True, log=None):
    if text:
        time.sleep(1)
def wrapped(path, *args, **options):
    options['log'] = 1
    write(path, *args, **options)
def alias(**options):
    d = options
    d['text'] = True
    write('out', **options)
def change(**options):
    options['text'] = True
    write('out', **options)
def pop(**options):
    options.pop('text')
    write('out', **options)
def bound(text=False, **options):
    write('out', **options)
async def binary(): wrapped('out', text=False)
async def formatted(): wrapped('out', text=True)
async def changed(): change(text=False)
async def copied(): alias(text=False)
async def removed(): pop(text=False)
async def consumed(): bound(text=False)
async def unknown(**opts): wrapped('out', **opts)
",
        &[
            "changed",
            "consumed",
            "copied",
            "formatted",
            "removed",
            "unknown",
        ],
    );
}

#[test]
fn generated_initializers_shadow_inherited_context_but_allow_explicit_setup() {
    assert_handlers(
        r"
import attrs
import time
from dataclasses import dataclass

class Parent:
    def __init__(self):
        time.sleep(1)

@attrs.define()
class Record(Parent):
    field: str

@dataclass
class Data(Parent):
    field: str

@attrs.define(init=False)
class Plain(Parent):
    pass

@attrs.define
class Hook(Parent):
    def __attrs_pre_init__(self):
        super().__init__()

@attrs.frozen
class Post:
    def __attrs_post_init__(self):
        time.sleep(1)

async def synthetic():
    Record('x')
    Data('x')

async def inherited(): Plain()
async def explicit(): Hook()
async def post(): Post()
",
        &["explicit", "inherited", "post"],
    );
}

#[test]
fn only_a_successful_await_of_the_same_future_proves_completion() {
    assert_handlers(
        r"
from concurrent.futures import Future
from asyncio import wrap_future as wrap
async def complete(f: Future):
    await wrap(f)
    return f.result()
async def failed(f: Future):
    await wrap(future=f)
    return f.exception()
async def pending(f: Future, g: Future):
    await wrap(g)
    return f.result()
async def rebound(f: Future):
    await wrap(f)
    f = Future()
    return f.exception()
async def cancelled(f: Future):
    try:
        await wrap(f)
    finally:
        return f.result()
async def unrelated(f: Future, wrap):
    await wrap(f)
    f.result()
",
        &["cancelled", "pending", "rebound", "unrelated"],
    );
}

#[test]
fn synchronous_as_completed_waits_on_iteration_only() {
    assert_handlers(
        r"
from concurrent.futures import as_completed, Future
import asyncio
async def polling(jobs: list[Future]):
    for f in as_completed(jobs, timeout=0):
        f.result()
        f.exception()
async def delayed_poll(jobs: list[Future]):
    iterator = as_completed(jobs, timeout=0)
    for f in iterator:
        f.result()
async def consuming(jobs: list[Future]):
    for f in as_completed(jobs):
        f.result()
async def delayed(jobs: list[Future]):
    iterator = as_completed(jobs)
    return list(iterator)
async def empty():
    return list(as_completed([]))
async def unconsumed(jobs: list[Future]):
    return as_completed(jobs)
async def offloaded(jobs: list[Future]):
    return await asyncio.to_thread(list, as_completed(jobs))
async def other(jobs: list[Future], g: Future):
    for f in as_completed(jobs, 0):
        g.result()
async def replaced(jobs: list[Future], g: Future):
    for f in as_completed(jobs, 0):
        f = g
        f.result()
",
        &["consuming", "delayed", "other", "replaced"],
    );
}

#[test]
fn optional_receiver_fields_survive_only_unrelated_updates() {
    assert_handlers(
        r"
import time
REGISTRY = {}
HOOKS = {}
class Record:
    def __init__(self, owner):
        self.owner = owner
def register(owner):
    owner.index = 1
    REGISTRY['current'] = owner
class Reader:
    def __init__(self, path=None, hooks=HOOKS, *, modify=False):
        self.source = path
        self.record = Record(self)
        if modify:
            self.mode = 'rw'
        self.plugins = {name: hook(self) for name, hook in hooks.items()}
        self.start()
    def start(self):
        register(self)
        self.read()
    def read(self):
        self.status = 'reading'
        if self.source is not None:
            time.sleep(1)
class Changed:
    def __init__(self, path=None, modify=False):
        self.path = path
        if modify:
            self.path = 'out'
        self.read()
    def read(self):
        if self.path is not None:
            time.sleep(2)
class Escaped:
    def __init__(self, hook, path=None):
        self.path = path
        hook(self)
        self.read()
    def read(self):
        if self.path is not None:
            time.sleep(3)
async def default(): Reader()
async def explicit(): Reader('out')
async def override(hooks): Reader(hooks=hooks)
async def spread(**kw): Reader(**kw)
async def mutated(): Changed(modify=True)
async def escaped(fn): Escaped(fn)
",
        &["escaped", "explicit", "mutated", "override", "spread"],
    );
}

#[test]
fn path_factories_prove_membership_but_not_the_platform_subclass() {
    assert_handlers(
        r"
import time
from pathlib import Path as DiskPath, PurePath
def handle(value):
    if not isinstance(value, (PurePath, str)):
        time.sleep(1)
def concrete(value):
    if type(value) is not DiskPath:
        time.sleep(1)
class Other:
    def expanduser(self):
        return ()
async def direct():
    handle(DiskPath('data'))
async def expanded():
    name = DiskPath('~').expanduser()
    handle(name)
async def explicit_pair():
    handle((DiskPath('data'), 'extra'))
async def annotated(value: DiskPath):
    handle(value)
async def unrelated():
    handle(Other().expanduser())
async def platform():
    concrete(DiskPath('data'))
",
        &["annotated", "explicit_pair", "platform", "unrelated"],
    );
}

#[test]
fn a_proven_branch_wins_a_tie_for_a_shared_sink_without_hiding_other_sinks() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("main.py"),
        r"
import time
from pathlib import Path, PurePath
def read():
    time.sleep(1)
def fallback():
    read()
    time.sleep(2)
def verified():
    read()
def load(value, flag):
    if isinstance(value, (PurePath, str)):
        verified()
    if flag:
        fallback()
async def default(flag):
    load(Path('~').expanduser(), flag)
",
    )
    .unwrap();
    let result = analyze_path_with_options(root.path(), &AnalysisOptions::defaults()).unwrap();
    let paths = &result.report.diagnostics;
    assert_eq!(paths.len(), 2, "{paths:#?}");
    let shared = paths.iter().find(|d| d.chain.len() == 5).unwrap();
    assert_eq!(shared.chain[2].function, "verified");
    let separate = paths.iter().find(|d| d.chain.len() == 4).unwrap();
    assert_eq!(separate.chain[2].function, "fallback");
}

#[test]
fn ordinary_guard_uncertainty_does_not_reorder_shared_sink_witnesses() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("main.py"),
        r"
import time
def read():
    time.sleep(1)
def first():
    read()
def second():
    read()
def load(flag):
    if flag:
        first()
    second()
async def default(flag):
    load(flag)
",
    )
    .unwrap();
    let result = analyze_path_with_options(root.path(), &AnalysisOptions::defaults()).unwrap();
    let paths = &result.report.diagnostics;
    assert_eq!(paths.len(), 1, "{paths:#?}");
    assert_eq!(paths[0].chain[2].function, "first");
}
