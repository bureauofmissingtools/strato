//! Test real ty resolutions, transitive paths, and competing async or lazy APIs.
use std::fs;
use strato_core::{
    AnalysisOptions, analyze_path_with_options, discovery::discover_project,
    graph_builder::build_call_graph, parser::parse_project, semantics::analyze_semantics,
};

fn project(source: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("main.py"), source).unwrap();
    dir
}

#[test]
fn framework_offloads_protect_only_the_callback() {
    let dir = project(
        r"from starlette.concurrency import run_in_threadpool as defer
from fastapi.concurrency import run_in_threadpool
from asgiref.sync import sync_to_async as wrap
from channels.db import database_sync_to_async
import time

def slow():
    time.sleep(1)

@wrap(thread_sensitive=False)
def wrapped():
    slow()

@database_sync_to_async
def database():
    slow()

async def safe():
    await defer(slow)
    await run_in_threadpool(func=slow)
    await wrap(slow)()
    await database_sync_to_async(slow)()
    await wrapped()
    await database()

async def eager():
    await defer(print, slow())
    await wrap(print)(slow())
    slow()
",
    );
    let opts = AnalysisOptions::defaults();
    let report = analyze_path_with_options(dir.path(), &opts).unwrap().report;
    assert_eq!(
        report
            .diagnostics
            .iter()
            .map(|d| d.intervention_location.line)
            .collect::<Vec<_>>(),
        [27, 28, 29],
        "{report:?}"
    );
    let manifest = discover_project(dir.path(), &opts).unwrap();
    let parsed = parse_project(&manifest).unwrap();
    let facts = analyze_semantics(&parsed).unwrap();
    let graph = build_call_graph(
        &parsed.syntax_by_path,
        &facts,
        &manifest.blocking_database,
        &manifest.config.executor_wrappers,
    );
    let protected = graph
        .edges()
        .iter()
        .filter(|e| e.protected && e.in_executor)
        .map(|e| graph.nodes()[e.via.unwrap().0].qualified_name.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        protected,
        std::collections::BTreeSet::from([
            "starlette.concurrency.run_in_threadpool",
            "fastapi.concurrency.run_in_threadpool",
            "asgiref.sync.sync_to_async",
            "channels.db.database_sync_to_async",
        ])
    );
}

#[test]
fn blocking_apis_require_a_known_sync_receiver_and_an_eager_operation() {
    let dir = project(
        r"from sqlalchemy.orm import Session as Db
from sqlalchemy.ext.asyncio import AsyncSession
import redis
import redis.asyncio as aio
import boto3, aioboto3
from celery import Celery
from celery.result import AsyncResult
from django.db.models import QuerySet
from sqlmodel import Session
from typing import Annotated
from fastapi import Depends
from deps import SessionDep

def load(db: Db):
    return db.execute('SELECT 1')

async def handler(db: Db, qs: QuerySet[int], injected: SessionDep):
    load(db)
    with Db() as session:
        session.commit()
    redis.Redis().get('user')
    cache = redis.from_url('redis://localhost')
    cache.set('key', 'value')
    client = boto3.client('s3')
    client.get_object(Bucket='bucket', Key='key')
    Celery().send_task('worker')
    AsyncResult('task').get()
    qs.exists()
    injected.exec('SELECT 1')

async def endpoint(session: Annotated[Session, Depends(get_db)]):
    session.refresh(obj)

async def safe(db: AsyncSession, qs: QuerySet, client: aio.Redis, other, items: list[Session]):
    await db.execute('SELECT 1')
    await client.get('user')
    await qs.aget(pk=1)
    qs.filter(pk=1)
    other.execute('SELECT 1')
    other.delay()
    other.get_object()
    items.get('key')
    Db().add(obj)
    redis.Redis().pipeline().get('key')
    await aioboto3.Session().client('s3').get_object()
",
    );
    fs::write(dir.path().join("deps.py"),
        "from typing import Annotated as A\nfrom sqlmodel import Session\nfrom fastapi import Depends\nSessionDep = A[Session, Depends(get_db)]\n",
    ).unwrap();
    let report = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults())
        .unwrap()
        .report;
    let hits = &report.diagnostics;
    assert_eq!(
        hits.iter()
            .map(|d| d.intervention_location.line)
            .collect::<Vec<_>>(),
        [18, 20, 21, 23, 25, 26, 27, 28, 29, 32],
        "{report:?}"
    );
    assert_eq!(hits[0].chain[1].function, "load");
    assert_eq!(
        hits[0].chain.last().unwrap().function,
        "sqlalchemy.orm.Session.execute"
    );
}

#[test]
fn project_implementations_and_custom_removals_take_precedence() {
    let dir = project(
        r"from redis import Redis
from sqlalchemy.orm import Session
from helpers import sync_to_async

@sync_to_async
def wrapped():
    import time
    time.sleep(1)

async def handler(db: Session):
    Redis().get('key')
    db.execute('SELECT 1')
    wrapped()
",
    );
    fs::write(
        dir.path().join("redis.py"),
        "class Redis:\n    def get(self, key): pass\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("helpers.py"),
        "def sync_to_async(func): return func\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("pyproject.toml"),
        "[tool.strato.blocking]\nremove=['sqlalchemy.orm.Session.execute']\n",
    )
    .unwrap();
    let report = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults())
        .unwrap()
        .report;
    assert_eq!(report.diagnostics.len(), 1, "{report:?}");
    assert_eq!(report.diagnostics[0].intervention_location.line, 13);
}

#[test]
fn decorated_tasks_publish_without_running_the_worker_body() {
    let dir = project(
        r"from tasks import send as imported
from celery import Celery
import time
app = Celery('workers')

@app.task
def run(): time.sleep(1)

@app.task(base=CustomTask)
def custom(): pass

def publish(): imported.delay()

async def handler(unknown):
    publish()
    run.apply_async()
    unknown.delay()
    custom.delay()
",
    );
    fs::write(dir.path().join("tasks.py"),
        "from celery import shared_task as task\nimport time\n@task(ignore_result=True)\ndef send(): time.sleep(2)\n",
    ).unwrap();
    let report = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults())
        .unwrap()
        .report;
    let terminals = report
        .diagnostics
        .iter()
        .map(|d| d.chain.last().unwrap().function.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        terminals,
        ["celery.Task.delay", "celery.Task.apply_async"],
        "{report:?}"
    );
}

#[test]
fn explicit_blocking_contract_overrides_builtin_adapter() {
    let dir = project(
        r"from asgiref.sync import sync_to_async
from strato import blocking

@blocking
@sync_to_async
def checked(): pass

async def handler():
    await checked()
",
    );
    let report = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults())
        .unwrap()
        .report;
    assert_eq!(report.diagnostics.len(), 1, "{report:?}");
    assert_eq!(
        report.diagnostics[0].chain.last().unwrap().function,
        "checked"
    );
}

#[test]
fn scoped_sessions_are_resolved_through_class_variables_and_imported_aliases() {
    let dir = project(
        r"from typing import ClassVar
from deps import SessionType, AsyncSessionType

class Record:
    session: ClassVar[SessionType]
    other: ClassVar[AsyncSessionType]

def rows():
    return Record.session.scalars(query).all()

async def handler():
    rows()
    Record.session.query(Record)
    await Record.other.scalars(query)
",
    );
    fs::write(dir.path().join("deps.py"),
        "from sqlalchemy.orm import Session, scoped_session\nfrom sqlalchemy.ext.asyncio import AsyncSession, async_scoped_session\nSessionType = scoped_session[Session]\nAsyncSessionType = async_scoped_session[AsyncSession]\n",
    ).unwrap();
    let report = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults())
        .unwrap()
        .report;
    assert_eq!(report.diagnostics.len(), 1, "{report:?}");
    assert_eq!(
        report.diagnostics[0].chain.last().unwrap().function,
        "sqlalchemy.orm.scoped_session.scalars"
    );
}

#[test]
fn tornado_executor_keeps_arguments_inline_and_ignores_unrelated_decorators() {
    let dir = project(
        r"from tornado.concurrent import run_on_executor as worker
import time
def run_on_executor(f): return f
class Service:
    @worker
    def fetch(self, value): time.sleep(1)
    @run_on_executor
    def local(self): time.sleep(2)
async def run(s: Service):
    await s.fetch(time.sleep(3))
    s.local()
",
    );
    let report = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults())
        .unwrap()
        .report;
    let mut lines: Vec<_> = report
        .diagnostics
        .iter()
        .map(|d| d.terminal_location.line)
        .collect();
    lines.sort_unstable();
    assert_eq!(lines, [8, 10]);
}

#[test]
fn running_loop_probe_only_excludes_the_no_loop_handler() {
    let dir = project(
        r"from asyncio import get_running_loop as running
import time
def probe():
    try: loop = running()
    except RuntimeError: time.sleep(1)
    else: time.sleep(2)
    finally: time.sleep(3)
async def run(other):
    probe()
    try:
        running()
        other()
    except RuntimeError: time.sleep(4)
    try: loop = other()
    except RuntimeError: time.sleep(5)
    try: other.loop = running()
    except RuntimeError: time.sleep(6)
",
    );
    let report = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults())
        .unwrap()
        .report;
    let mut lines: Vec<_> = report
        .diagnostics
        .iter()
        .map(|d| d.terminal_location.line)
        .collect();
    lines.sort_unstable();
    assert_eq!(lines, [6, 7, 13, 15, 17]);
}

fn home_assistant_project() -> tempfile::TempDir {
    let root = project(
        r"from homeassistant.components.app import relay
async def external(f):
    relay(f)

import asyncio
from homeassistant.components.app import transferred, other_runner
def run(f):
    asyncio.run(other_runner(f))
def post(other_loop, f):
    asyncio.run_coroutine_threadsafe(transferred(f), other_loop)
",
    );
    let package = root.path().join("homeassistant");
    for sub in ["", "components", "helpers"] {
        let dir = package.join(sub);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("__init__.py"), "").unwrap();
    }
    fs::write(
        package.join("core.py"),
        r"import asyncio
class HomeAssistant:
    def __init__(self):
        self.loop = asyncio.get_running_loop()
        self.loop_thread_id = self.loop._thread_id
",
    )
    .unwrap();
    fs::write(
        package.join("bootstrap.py"),
        r"from homeassistant.helpers import frame
from homeassistant.core import HomeAssistant
async def start():
    frame.async_setup(HomeAssistant())
",
    )
    .unwrap();
    fs::write(
        package.join("components/app.py"),
        r"import asyncio
from homeassistant.core import HomeAssistant
from homeassistant.helpers import frame

def submit_back(hass: HomeAssistant, f):
    asyncio.run_coroutine_threadsafe(return_to_app(f), hass.loop)
async def return_to_app(f):
    relay(f)
def relay(f):
    frame.report(f)
async def transferred(f):
    relay(f)
async def other_runner(f):
    relay(f)
async def async_setup_entry(f):
    await transferred(f)
async def foreign_object(other, f):
    frame.unknown(other, f)
async def shadowed(holder, f):
    frame.shadow(holder, f)
",
    )
    .unwrap();
    fs::write(
        package.join("components/other.py"),
        r"import asyncio
from homeassistant.components.app import relay
async def private_loop(f):
    relay(f)
def start(f):
    asyncio.run(private_loop(f))
",
    )
    .unwrap();
    fs::write(
        package.join("helpers/frame.py"),
        r"from homeassistant.core import HomeAssistant
from concurrent.futures import Future
import threading
class Holder:
    hass: HomeAssistant | None = None
_hass = Holder()
def async_setup(hass: HomeAssistant):
    _hass.hass = hass
def report(f: Future):
    if (hass := _hass.hass) is None:
        raise RuntimeError
    if hass.loop_thread_id != threading.get_ident():
        f.result()
def unknown(hass: HomeAssistant, f: Future):
    if hass.loop_thread_id != threading.get_ident():
        f.result()

def shadow(_hass: Holder, f: Future):
    if (hass := _hass.hass) is None:
        raise RuntimeError
    if hass.loop_thread_id != threading.get_ident():
        f.result()
",
    )
    .unwrap();

    root
}

#[test]
fn only_home_assistant_loop_entries_own_the_registered_instance() {
    let root = home_assistant_project();
    let package = root.path().join("homeassistant");
    let callers = || {
        let report = analyze_path_with_options(root.path(), &AnalysisOptions::defaults())
            .unwrap()
            .report;
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        let mut callers = Vec::new();
        for diagnostic in report.diagnostics {
            assert!(
                diagnostic
                    .chain
                    .last()
                    .unwrap()
                    .function
                    .ends_with("Future.result")
            );
            callers.push(diagnostic.chain[0].function.clone());
        }
        callers.sort();
        callers
    };
    assert_eq!(
        callers(),
        [
            "external",
            "foreign_object",
            "other_runner",
            "private_loop",
            "shadowed",
            "transferred"
        ]
    );

    // The same package and field names are insufficient if the constructor
    // takes its loop from elsewhere, or if no startup registration resolves.
    let core = package.join("core.py");
    let original = fs::read_to_string(&core).unwrap();
    fs::write(
        &core,
        original.replace("get_running_loop", "new_event_loop"),
    )
    .unwrap();
    let all = [
        "async_setup_entry",
        "external",
        "foreign_object",
        "other_runner",
        "private_loop",
        "return_to_app",
        "shadowed",
        "transferred",
    ];
    assert_eq!(callers(), all);
    fs::write(&core, original).unwrap();
    fs::write(package.join("bootstrap.py"), "").unwrap();
    assert_eq!(callers(), all);
}

#[test]
fn ordinary_runners_do_not_turn_a_private_helper_into_a_public_entry() {
    let dir = project(
        r"import asyncio
from app import _log
def launch():
    asyncio.run(_log(False))
",
    );
    fs::write(
        dir.path().join("app.py"),
        r"import time
async def _log(enabled):
    if enabled:
        time.sleep(1)

async def request():
    await _log(True)
",
    )
    .unwrap();
    let report = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults())
        .unwrap()
        .report;
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    let [hit] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(hit.chain[0].function, "request");
    assert_eq!(hit.terminal_location.line, 4);
}

#[test]
fn source_delegation_requires_a_live_synchronous_route_and_both_catalog_rules() {
    let dir = project(
        r"from sqlalchemy.orm import Session
import asyncio
async def query(db: Session):
    return db.execute('SELECT 1')
async def offloaded(db: Session):
    return await asyncio.to_thread(db.execute, 'SELECT 1')
",
    );
    let root = dir.path();
    for (package, init) in [
        ("orm", "from .session import Session as Session"),
        ("engine", "from .base import Connection as Connection"),
    ] {
        let path = root.join("sqlalchemy").join(package);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("__init__.py"), init).unwrap();
    }
    fs::write(root.join("sqlalchemy/__init__.py"), "").unwrap();
    let connection = root.join("sqlalchemy/engine/base.py");
    let session = root.join("sqlalchemy/orm/session.py");
    let config = root.join("pyproject.toml");
    let run = || {
        analyze_path_with_options(root, &AnalysisOptions::defaults())
            .unwrap()
            .report
            .diagnostics
    };
    let delegate = r"from ..engine import Connection
class Session:
    conn: Connection
    def execute(self, stmt):
        return self.forward(stmt, True)
    def forward(self, stmt, enabled):
        if enabled:
            return self.conn.execute(stmt)
";
    fs::write(&session, delegate).unwrap();
    fs::write(
        &connection,
        "class Connection:\n    def execute(self, stmt): pass",
    )
    .unwrap();
    assert_eq!(run(), []);
    fs::write(
        &connection,
        "from driver import cursor
def dispatch(connection, stmt):
    return cursor(connection).execute(stmt)
class Connection:
    def execute(self, stmt):
        return dispatch(self, stmt)
",
    )
    .unwrap();
    fs::write(&session, delegate.replace("True", "False")).unwrap();
    assert_eq!(run(), []);
    fs::write(&session, delegate).unwrap();
    let hits = run();
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].chain[0].function, "query");
    assert_eq!(
        hits[0].category,
        strato_core::types::BlockingCategory::DatabaseIo
    );
    for name in [
        "sqlalchemy.orm.Session.execute",
        "sqlalchemy.engine.Connection.execute",
    ] {
        fs::write(
            &config,
            format!("[tool.strato.blocking]\nremove=['{name}']\n"),
        )
        .unwrap();
        assert_eq!(run(), []);
    }
}
