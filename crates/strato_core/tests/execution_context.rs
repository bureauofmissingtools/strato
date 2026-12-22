//! Context evidence is scoped to a specific entry and path.
use std::{collections::BTreeMap, fs};
use strato_core::{
    AnalysisOptions, analyze_path_with_options,
    context::{EntryKind, ExecutionContext},
    propagator::SourceContext,
};

fn analyze(source: &str) -> BTreeMap<String, ExecutionContext> {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("main.py"), source).unwrap();
    fs::write(
        dir.path().join("pyproject.toml"),
        "[tool.strato]\ncache_enabled=true\n",
    )
    .unwrap();
    let options = AnalysisOptions::defaults();
    let run = || {
        analyze_path_with_options(dir.path(), &options)
            .unwrap()
            .report
    };
    let report = run();
    assert_eq!(report, run(), "cached lexical evidence must be equivalent");
    report
        .diagnostics
        .into_iter()
        .map(|d| (d.chain[0].function.clone(), d.context))
        .collect()
}

#[test]
fn registrations_decorators_and_aliases_identify_framework_entries() {
    let entries = analyze(
        r"
from fastapi import APIRouter as Routes
from starlette.routing import Route
from starlette.background import BackgroundTask
from django.urls import path
from django.views import View
from aiohttp import web
from discord.ext import commands, tasks
from celery import shared_task
import time
router = Routes()
table = web.RouteTableDef()
bot = commands.Bot(command_prefix='!')

@router.get('/')
async def health(active: bool):
    if active:
        time.sleep(1)

async def probe():
    await health(False)

@router.on_event('startup')
async def warm():
    time.sleep(1)

@router.on_event(event_type='shutdown')
async def close():
    time.sleep(1)

@router.websocket('/ws')
async def connect():
    time.sleep(1)

async def dashboard():
    time.sleep(1)
routes = [Route('/', endpoint=dashboard)]

async def send():
    time.sleep(1)
task = BackgroundTask(send)

class Report(View):
    async def get(self, request):
        time.sleep(1)

async def index(request):
    time.sleep(1)
urlpatterns = [path('', index)]

@table.post('/upload')
async def upload(request):
    time.sleep(1)

@bot.event
async def on_message(event):
    time.sleep(1)

@tasks.loop(seconds=60)
async def poll():
    time.sleep(1)

@shared_task
async def process():
    time.sleep(1)
",
    );
    for (name, entry, framework) in [
        ("health", EntryKind::Route, "fastapi"),
        ("warm", EntryKind::Startup, "fastapi"),
        ("close", EntryKind::Shutdown, "fastapi"),
        ("connect", EntryKind::Connection, "fastapi"),
        ("dashboard", EntryKind::Route, "starlette"),
        ("send", EntryKind::Background, "starlette"),
        ("Report.get", EntryKind::Route, "django"),
        ("index", EntryKind::Route, "django"),
        ("upload", EntryKind::Route, "aiohttp"),
        ("on_message", EntryKind::Message, "discord.py"),
        ("poll", EntryKind::Background, "discord.py"),
        ("process", EntryKind::Worker, "celery"),
    ] {
        assert_eq!(
            entries.get(name).map(|e| (e.entry, e.framework)),
            Some((entry, Some(framework))),
            "{name}: {entries:?}"
        );
    }
    assert!(!entries.contains_key("probe"));
}

#[test]
fn repeated_work_follows_the_path_and_honors_python_evaluation_order() {
    let entries = analyze(
        r"
import time
def slow():
    time.sleep(1)
    return []
def helper():
    for _ in range(3):
        slow()
async def via_helper():
    helper()
async def iteration(stream):
    async for item in stream:
        slow()
async def test_condition():
    while slow():
        pass
async def setup():
    for item in slow():
        pass
async def element(items):
    return [slow() for item in items]
async def iterable():
    return [item for item in slow()]
async def once(items):
    for item in items:
        def inner():
            slow()
    inner()
",
    );
    for name in ["via_helper", "iteration", "test_condition", "element"] {
        assert_eq!(
            entries.get(name).map(|e| e.repeated),
            Some(true),
            "{name}: {entries:?}"
        );
    }
    for name in ["setup", "iterable", "once"] {
        assert_eq!(
            entries.get(name).map(|e| e.repeated),
            Some(false),
            "{name}: {entries:?}"
        );
    }
}

#[test]
fn rebindings_and_unrelated_decorators_do_not_imply_a_route() {
    let entries = analyze(
        r"
from fastapi import FastAPI
import time
app = FastAPI()
app = LocalObject()
@app.get('/')
async def startup():
    time.sleep(1)
@other.get('/')
async def connect():
    time.sleep(1)
",
    );
    for name in ["startup", "connect"] {
        assert_eq!(entries[name], ExecutionContext::default());
    }
}

#[test]
fn path_category_is_independent_from_entry_role() {
    let dir = tempfile::tempdir().unwrap();
    for folder in ["tests", "examples"] {
        let package = dir.path().join(folder);
        fs::create_dir(&package).unwrap();
        fs::write(
            package.join("run.py"),
            "import time\nasync def run(): time.sleep(1)\n",
        )
        .unwrap();
    }
    let report = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults())
        .unwrap()
        .report;
    let contexts: Vec<_> = report
        .diagnostics
        .iter()
        .map(|d| (d.context.source, d.context.entry))
        .collect();
    assert_eq!(
        contexts,
        [
            (SourceContext::Example, EntryKind::Example),
            (SourceContext::Test, EntryKind::Test)
        ]
    );
}

#[test]
fn lifecycle_hints_apply_to_helpers_without_promoting_them_to_roots() {
    let entries = analyze(
        r"
import time
import sqlite3
from fastapi import FastAPI
from functools import cache
app = FastAPI()

class Server:
    async def startup(self):
        time.sleep(1)
    async def _shutdown(self):
        time.sleep(1)
    async def _connect(self):
        time.sleep(1)
    async def lazy_init(self):
        time.sleep(1)

async def start():
    await Server().startup()
async def end():
    await Server()._shutdown()
async def prepare():
    await Server()._connect()
async def first_use():
    await Server().lazy_init()
@cache
def load():
    time.sleep(1)
async def demand():
    load()
async def database():
    sqlite3.connect('data.db')
@app.get('/')
async def index():
    await Server()._connect()
",
    );
    for (name, expected) in [
        ("start", EntryKind::Startup),
        ("end", EntryKind::Shutdown),
        ("prepare", EntryKind::Connection),
        ("first_use", EntryKind::LazyInit),
        ("demand", EntryKind::LazyInit),
        ("database", EntryKind::Connection),
        ("index", EntryKind::Route),
    ] {
        assert_eq!(
            entries.get(name).map(|e| e.entry),
            Some(expected),
            "{name}: {entries:?}"
        );
    }
    assert!(!entries.keys().any(|key| key.starts_with("Server.")));
}

#[test]
fn grouping_keeps_once_and_repeated_calls_to_the_same_helper_separate() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("main.py"),
        r"
import time
def helper():
    time.sleep(1)
async def run(items):
    helper()
    for item in items:
        helper()
",
    )
    .unwrap();
    let mut options = AnalysisOptions::defaults();
    options.group_by_site = true;
    let report = analyze_path_with_options(dir.path(), &options)
        .unwrap()
        .report;
    let mut calls: Vec<_> = report
        .diagnostics
        .iter()
        .map(|d| (d.intervention_location.line, d.context.repeated))
        .collect();
    calls.sort_unstable();
    assert_eq!(calls, [(6, false), (8, true)]);
}
