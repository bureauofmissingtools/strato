//! End-to-end execution timing and implicit Python protocol regressions.
use std::fs;
use strato_core::{AnalysisOptions, analyze_path_with_options, reporter::Diagnostic};

fn analyze(source: &str) -> Vec<Diagnostic> {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("main.py"), source).unwrap();
    let result = analyze_path_with_options(root.path(), &AnalysisOptions::defaults()).unwrap();
    assert!(
        result.report.warnings.is_empty(),
        "{:?}",
        result.report.warnings
    );
    result.report.diagnostics
}

fn assert_handlers(source: &str, expected: &[&str]) {
    let hits = analyze(source);
    let mut actual = hits
        .iter()
        .map(|d| d.chain[0].function.as_str())
        .collect::<Vec<_>>();
    actual.sort_unstable();
    assert_eq!(actual, expected, "{hits:#?}");
}

#[test]
fn suspended_work_runs_only_when_consumed() {
    assert_handlers(
        r"
import asyncio, time
def rows():
    time.sleep(1)
    yield 1
def eager():
    time.sleep(1)
    return []
async def safe():
    a = rows()
    b = (time.sleep(2) for _ in range(3))
    await asyncio.to_thread(list, rows())
    return a, b
async def direct(): return list(rows())
async def delayed():
    result = rows()
    return list(result)
async def loop():
    for row in rows(): print(row)
async def expr(): return list(time.sleep(1) for _ in range(2))
async def first_iterable(): return (x for x in eager())
",
        &["delayed", "direct", "expr", "first_iterable", "loop"],
    );
}

#[test]
fn close_does_not_execute_a_coroutine_or_its_callback() {
    assert_handlers(
        r"
import time
async def task(): time.sleep(1)
async def run(f): return f()
def work(): time.sleep(1)
async def closed():
    task().close()
    run(work).close()
async def executed(): await run(work)
",
        &["executed", "task"],
    );
}

#[test]
fn decorators_and_classes_run_in_the_defining_scope() {
    assert_handlers(
        r"
import time
def register(fn):
    time.sleep(1)
    return fn
@register
async def safe(): pass
async def nested():
    @register
    def local(): pass
async def body():
    class Settings:
        value = time.sleep(2)
        def unused(self): time.sleep(3)
    return Settings
def wrap(fn):
    def inner():
        time.sleep(4)
        return fn()
    return inner
@wrap
def work(): pass
async def wrapped(): work()
",
        &["body", "nested", "wrapped"],
    );
}

#[test]
fn returned_wrapper_can_have_a_type_only_cast() {
    assert_handlers(
        r"
from typing import cast as preserve
import time
def decorate(fn):
    def inner():
        time.sleep(1)
        return fn()
    return preserve(object, inner)
def unrelated(fn):
    def cast(t, v): return fn
    def inner(): time.sleep(2)
    return cast(object, inner)
@decorate
def work(): pass
@unrelated
def safe(): pass
async def wrapped(): work()
async def shadowed(): safe()
",
        &["wrapped"],
    );
}

#[test]
fn only_scheduled_and_awaited_callbacks_run_through_a_sync_wrapper() {
    assert_handlers(
        r"
import asyncio, time
async def run(cb): await cb()
async def discard(cb): cb()
class Host:
    def submit(self, coro): return asyncio.create_task(coro)
    def keep(self, coro): self.pending = coro
def schedule(fn):
    def inner(host: Host): host.submit(run(fn))
    return inner
def keep(fn):
    def inner(host: Host): host.keep(run(fn))
    return inner
def drop(fn):
    def inner(): asyncio.create_task(discard(fn))
    return inner
def nested(fn):
    def inner(): return lambda: asyncio.create_task(run(fn))
    return inner
def never(fn):
    def inner():
        if False: asyncio.create_task(run(fn))
    return inner
@schedule
async def scheduled(): time.sleep(1)
@keep
async def delayed(): time.sleep(2)
@drop
async def ignored(): time.sleep(3)
@nested
async def stored(): time.sleep(4)
@never
async def unreachable(): time.sleep(5)
",
        &["scheduled"],
    );
}

#[test]
fn unreachable_calls_are_skipped_but_ordinary_conditions_remain() {
    assert_handlers(
        r"
import time
async def safe():
    if False: time.sleep(1)
    return
    time.sleep(1)
async def reachable(flag):
    if flag: time.sleep(1)
",
        &["reachable"],
    );
}

#[test]
fn callback_binding_survives_logging_and_respects_reassignment() {
    let hits = analyze(
        r"
import time
def work(): time.sleep(1)
def invoke(f):
    print('running')
    return f()
def discarded(f):
    f = print
    f()
def delayed(f):
    return lambda: f()
async def main():
    discarded(work)
    delayed(work)
    invoke(print)
    invoke(work)
",
    );
    assert_eq!(hits.len(), 1, "{hits:#?}");
    assert_eq!(
        hits[0]
            .chain
            .iter()
            .map(|link| link.function.as_str())
            .collect::<Vec<_>>(),
        ["main", "invoke", "work", "time.sleep"]
    );
}

#[test]
fn bound_lambdas_and_partials_can_be_called_or_safely_offloaded() {
    assert_handlers(
        r"
import time, asyncio
from functools import partial
pause = lambda: time.sleep(1)
async def global_lambda(): pause()
async def local_lambda():
    wait = lambda: time.sleep(2)
    wait()
async def local_partial():
    wait = partial(time.sleep, 3)
    wait()
async def offload():
    wait = partial(time.sleep, 4)
    await asyncio.to_thread(wait)
    await asyncio.to_thread(pause)
",
        &["global_lambda", "local_lambda", "local_partial"],
    );
}

#[test]
fn implicit_operations_respect_conversion_and_access_direction() {
    assert_handlers(
        r#"
import time
class Box:
    def __iter__(self): return self
    def __next__(self):
        time.sleep(1)
        raise StopIteration
    def __len__(self):
        time.sleep(1)
        return 0
    def __str__(self):
        time.sleep(1)
        return 'value'
    def __setitem__(self, key, val): time.sleep(1)
    def __delitem__(self, key): time.sleep(1)
    def __getitem__(self, key): return key
class Other:
    def __format__(self, spec):
        time.sleep(1)
        return 'value'
async def length(): return len(Box())
async def next_item(): return next(Box())
async def loop():
    for item in Box(): pass
async def formatted(): return f"{Box()}"
async def write(): Box()[0] = 1
async def delete(): del Box()[0]
async def clean():
    x = Box()[0]
    return f"{Other()!r}"
"#,
        &[
            "delete",
            "formatted",
            "length",
            "loop",
            "next_item",
            "write",
        ],
    );
}

#[test]
fn unannotated_member_uses_each_callers_receiver() {
    assert_handlers(
        r"
import time
class Worker:
    def work(self): time.sleep(1)
class Safe:
    def work(self): pass
def run(worker): worker.work()
def mixed(worker): worker.work()
async def handler(): run(Worker())
async def both():
    mixed(Safe())
    mixed(Worker())
async def safe(): mixed(Safe())
async def unknown(worker): mixed(worker)
",
        &["both", "handler"],
    );
}

#[test]
fn generator_callbacks_and_lazy_iterators_are_suspended_until_consumption() {
    assert_handlers(
        r"
import time
def items():
    time.sleep(1)
    yield 1
def invoke(fn): return fn()
class Rows:
    def __iter__(self):
        time.sleep(1)
        yield 1
async def safe():
    invoke(items)
    iter(Rows())
    return (x for x in Rows())
async def consumed(): return list(invoke(items))
async def nested(): return list(x for x in items())
async def advanced(): return list(x for x in Rows())
",
        &["advanced", "consumed", "nested"],
    );
}

#[test]
fn next_dispatches_on_the_iterator_not_the_iterable() {
    assert_handlers(
        r"
import time
class Iterator:
    def __next__(self):
        time.sleep(1)
        raise StopIteration
class Container:
    def __iter__(self): return Iterator()
class Empty:
    def __iter__(self): return iter([])
    def __next__(self): time.sleep(2)
async def consumed():
    for row in Container(): print(row)
async def safe():
    for row in Empty(): print(row)
",
        &["consumed"],
    );
}

#[test]
fn callback_offload_does_not_hide_ordinary_setup_work() {
    let hits = analyze(
        r"
import time, asyncio
from strato import unblocker
def work(): time.sleep(2)
@unblocker
def offload(callback):
    time.sleep(1)
    return asyncio.to_thread(callback)
async def handler(): await offload(work)
",
    );
    assert_eq!(hits.len(), 1, "{hits:#?}");
    assert_eq!(hits[0].primary_location.line, 7);
    assert_eq!(hits[0].chain[1].function, "offload");
}

#[test]
fn runtime_branch_of_a_type_checking_guard_is_visited() {
    let hits = analyze(
        r"
import time
from typing import TYPE_CHECKING
async def handler():
    if TYPE_CHECKING: time.sleep(1)
    else: time.sleep(2)
",
    );
    assert_eq!(hits.len(), 1, "{hits:#?}");
    assert_eq!(hits[0].primary_location.line, 6);
}

#[test]
fn only_proven_returned_callbacks_run_at_the_later_invocation() {
    assert_handlers(
        r"
import asyncio, time
def keep(cb): return cb
def replace(cb): return safe
def safe(): pass
def block(): time.sleep(1)
def suspended():
    time.sleep(1)
    yield 1
async def immediate(): keep(block)()
async def later():
    saved = keep(block)
    saved()
async def pending(): return keep(block)
async def offload():
    saved = keep(block)
    await asyncio.to_thread(saved)
async def reassigned():
    saved = keep(block)
    saved = safe
    saved()
async def replaced(): replace(block)()
async def unused(): keep(suspended)()
async def ambiguous(flag):
    if flag: saved = keep(block)
    else: saved = keep(safe)
    saved()
async def dynamic(keep): keep(block)()
",
        &["immediate", "later"],
    );
}

#[test]
fn iterator_consumers_require_known_identity_and_advancing_bounds() {
    assert_handlers(
        r"
import asyncio, time
from itertools import islice as take
from collections import deque as drain
def rows():
    time.sleep(1)
    yield 1
async def direct(): return list(take(rows(), 1))
async def delayed():
    stream = rows()
    batch = take(stream, None)
    return next(batch)
async def exhausted(): return drain(rows(), maxlen=0)
async def worker(): return await asyncio.to_thread(list, take(rows(), 1))
async def later(): return take(rows(), 1)
async def zero(): return list(take(rows(), 0))
async def unknown(limit): return list(take(rows(), limit))
async def shadowed(take, drain):
    drain(rows())
    return list(take(rows(), 1))
",
        &["delayed", "direct", "exhausted"],
    );
}
