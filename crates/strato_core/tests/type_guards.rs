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
