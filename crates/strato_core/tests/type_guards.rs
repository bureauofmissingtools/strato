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
