//! Receiver-aware coverage with real semantic queries and negative controls.
use strato_core::{AnalysisOptions, analyze_path_with_options};

#[test]
fn blocking_apis_use_the_receiver_and_leave_async_alternatives_alone() {
    let dir = tempfile::tempdir().unwrap();
    let source = r"
import asyncio
import threading
import httpx
import sqlite3
from requests import Session as WebSession
from pathlib import Path

async def run(conn: sqlite3.Connection, cursor: sqlite3.Cursor, e: threading.Event,
              session: WebSession, client: httpx.Client, path: Path):
    conn.execute('select 1')
    cursor.fetchall()
    e.wait()
    path.open()
    httpx.get('https://example.com')
    client.post('https://example.com')
    session.get('https://example.com')
    with WebSession() as s:
        s.post('https://example.com')

async def clean(e: asyncio.Event, client: httpx.AsyncClient, data: dict):
    await e.wait()
    await client.get('https://example.com')
    data.get('value')
";
    std::fs::write(dir.path().join("main.py"), source).unwrap();
    let result = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults()).unwrap();
    let lines: Vec<_> = result
        .report
        .diagnostics
        .iter()
        .map(|hit| hit.primary_location.line)
        .collect();
    assert_eq!(
        lines,
        [11, 12, 13, 14, 15, 16, 17, 19],
        "{:?}",
        result.report
    );
    assert!(
        result.report.diagnostics[4]
            .help
            .contains("httpx.AsyncClient")
    );
}

#[test]
fn chained_sqlite_query_preserves_both_operations() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("main.py"),
        "import sqlite3\nasync def handler(conn: sqlite3.Connection):\n    conn.execute('SELECT 1').fetchall()\n",
    ).unwrap();
    let mut options = AnalysisOptions::defaults();
    options.group_by_site = true;
    let result = analyze_path_with_options(dir.path(), &options).unwrap();
    let mut roots = result
        .report
        .diagnostics
        .iter()
        .map(|hit| hit.chain.last().unwrap().function.as_str())
        .collect::<Vec<_>>();
    roots.sort_unstable();
    assert_eq!(
        roots,
        ["sqlite3.Connection.execute", "sqlite3.Cursor.fetchall"]
    );
}

#[test]
fn sqlite_control_statements_require_a_known_memory_connection() {
    let dir = tempfile::tempdir().unwrap();
    let source = r"import sqlite3 as db
async def run(name, mode, sql, factory: type[db.Connection]):
    uri = 'file:{}?mode=memory&cache=shared'.format(name)
    conn = db.connect(uri, uri=True, check_same_thread=False)
    conn.execute('PRAGMA query_only=1')
    conn.execute(sql)
    conn.execute('SELECT * FROM events').fetchone()
    conn.execute('ATTACH DATABASE ? AS disk', ('large.db',))
    conn.execute('PRAGMA journal_mode=WAL')
    db.connect(':memory:').execute('select sqlite_version()').fetchone()
    db.connect('data.db').execute('PRAGMA query_only=1')
    db.connect(uri).execute('PRAGMA query_only=1')
    db.connect('file:db?mode={}'.format(mode), uri=True).execute('PRAGMA query_only=1')
    conn = db.connect(':memory:', factory=factory)
    conn.execute('PRAGMA query_only=1')
";
    std::fs::write(dir.path().join("main.py"), source).unwrap();
    let result = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults()).unwrap();
    let lines = result
        .report
        .diagnostics
        .iter()
        .map(|hit| hit.terminal_location.line)
        .collect::<Vec<_>>();
    assert_eq!(
        lines,
        [4, 6, 7, 7, 8, 9, 10, 11, 11, 12, 12, 13, 13, 14, 15]
    );

    std::fs::write(
        dir.path().join("pyproject.toml"),
        "[tool.strato.blocking]
add=[{name='sqlite3.Connection.execute',help='review SQL',category='other'}]
",
    )
    .unwrap();
    let configured = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults()).unwrap();
    assert!(
        configured
            .report
            .diagnostics
            .iter()
            .any(|hit| hit.terminal_location.line == 5 && hit.help.contains("review SQL"))
    );
}

#[test]
fn file_operations_in_asyncio_and_aiohttp_distinguish_in_memory_data() {
    let dir = tempfile::tempdir().unwrap();
    let source = r"import os, ssl
async def worker(ctx: ssl.SSLContext):
    os.remove('sock')
    os.fstat(1)
    ctx.load_cert_chain('cert.pem')
    ctx.load_verify_locations('ca.pem')
    ctx.load_verify_locations(cadata='pem')
    ctx.load_verify_locations(None, None, 'pem')
    ctx.load_verify_locations(cafile='cert.pem', cadata='pem')
";
    std::fs::write(dir.path().join("main.py"), source).unwrap();
    let result = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults()).unwrap();
    let lines: Vec<_> = result
        .report
        .diagnostics
        .iter()
        .map(|d| d.primary_location.line)
        .collect();
    assert_eq!(lines, [3, 4, 5, 6, 9], "{:?}", result.report);
}

#[test]
fn every_documented_builtin_resolves_from_its_public_spelling() {
    use std::fmt::Write;
    use strato_core::{database::effective_database, types::BlockingConfig};
    let database = effective_database(&BlockingConfig::default());
    let appendix = include_str!("../../../docs/book/src/appendix-a-blocking-function-database.md");
    let mut modules =
        std::collections::BTreeSet::from(["urllib.request", "http.client", "concurrent.futures"]);
    for name in database.entries.keys() {
        modules.insert(name.split_once('.').unwrap().0);
    }
    let mut source = String::new();
    for module in modules {
        writeln!(source, "import {module}").unwrap();
    }
    source.push_str("async def handler():\n");
    source.push_str("    stream = open('document', 'w+')\n");
    let first = source.lines().count() + 1;
    // This checks symbol resolution only. No generated call is executed.
    for (name, entry) in &database.entries {
        assert!(
            appendix.contains(&format!("| `{name}` | {} |", entry.help)),
            "{name}"
        );
        let (owner, member) = name.rsplit_once('.').unwrap();
        let class = owner.rsplit('.').next().unwrap();
        let invocation = if matches!(owner, "json" | "yaml") {
            if member.ends_with("dump") {
                format!("{name}({{}}, stream)")
            } else {
                format!("{name}(stream)")
            }
        } else if name == "ssl.create_default_context" {
            format!("{name}(cafile='ca.pem')")
        } else if name == "zipfile.ZipFile" {
            format!("{name}('archive.zip')")
        } else if owner == "boto3.client" {
            format!("{owner}('s3').{member}()")
        } else if matches!(owner, "socket.socket" | "sqlalchemy.orm.scoped_session")
            || class.starts_with(char::is_uppercase)
        {
            format!("{owner}().{member}()")
        } else {
            format!("{name}()")
        };
        if name == "dask.utils.tmpfile" {
            writeln!(source, "    with {invocation}: pass").unwrap();
        } else if matches!(
            member,
            "as_completed" | "iterdir" | "walk" | "fwalk" | "rglob" | "glob"
        ) {
            writeln!(source, "    list({invocation})").unwrap();
        } else {
            writeln!(source, "    {invocation}").unwrap();
        }
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("main.py"), source).unwrap();
    let result = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults()).unwrap();
    let hits = result.report.diagnostics;
    let lines = hits
        .iter()
        .map(|d| d.primary_location.line)
        .collect::<std::collections::BTreeSet<_>>();
    for (i, name) in database.entries.keys().enumerate() {
        assert!(lines.contains(&(first + i)), "Unrecognized built-in {name}");
    }
}

#[test]
fn blocking_families_distinguish_explicit_polls_offloading_and_async_receivers() {
    let dir = tempfile::tempdir().unwrap();
    let source = r"import asyncio, concurrent.futures, os, pathlib, queue, select, socket, subprocess, threading, shutil
async def blocking(q: queue.Queue, t: threading.Thread, lock: threading.Lock, f: concurrent.futures.Future,
                   e: threading.Event, p: pathlib.Path):
    q.get()
    q.put(0)
    q.join()
    t.join()
    lock.acquire()
    f.result()
    e.wait(1)
    socket.getaddrinfo('example.org', 443)
    os.fsync(1)
    os.chmod('name', 0)
    os.makedirs('nested')
    os.rename('a', 'b')
    os.replace('a', 'b')
    os.unlink('name')
    p.mkdir()
    p.unlink()
    p.resolve()
    list(p.iterdir())
    shutil.copyfile('a', 'b')
    subprocess.Popen(['cat'])
    select.select([], [], [], 1)

async def clean(q: queue.Queue, t: threading.Thread, lock: threading.Lock, f: concurrent.futures.Future,
                e: threading.Event, client: asyncio.Queue, task: asyncio.Future):
    q.get(False)
    q.get(block=False)
    q.get(timeout=0.0)
    q.put(1, False)
    q.put(1, timeout=0)
    q.get_nowait()
    q.put_nowait(0)
    t.join(0)
    e.wait(timeout=0)
    lock.acquire(blocking=False)
    f.result(0)
    select.select([], [], [], 0)
    await asyncio.to_thread(q.get)
    await client.get()
    task.result()
";
    std::fs::write(dir.path().join("main.py"), source).unwrap();
    let result = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults()).unwrap();
    let lines: Vec<_> = result
        .report
        .diagnostics
        .iter()
        .map(|d| d.primary_location.line)
        .collect();
    assert_eq!(lines, (4..=24).collect::<Vec<_>>());
}

#[test]
fn read_write_rules_preserve_concrete_file_and_memory_receiver_identity() {
    let dir = tempfile::tempdir().unwrap();
    let source = r"import io
from typing import BinaryIO, TextIO
async def read(f: BinaryIO, out: TextIO, disk: io.BufferedReader):
    f.read()
    out.write('test')
    disk.read()
    with open('input', 'rb') as handle:
        handle.read()
async def clean():
    io.BytesIO(b'data').read()
    io.StringIO('data').read()
    buf = io.BytesIO()
    buf.write(b'test')
";
    std::fs::write(dir.path().join("main.py"), source).unwrap();
    let result = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults()).unwrap();
    let lines: Vec<_> = result
        .report
        .diagnostics
        .iter()
        .map(|d| d.primary_location.line)
        .collect();
    assert_eq!(lines, [6, 7, 8]);
}

#[test]
fn lazy_filesystem_iterators_are_only_reported_when_they_run() {
    let dir = tempfile::tempdir().unwrap();
    let source = r"import os, pathlib
async def handler(p: pathlib.Path):
    p.iterdir()
    list(p.iterdir())
    entries = os.walk('.')
    for item in entries: pass
    return p.glob('*')
";
    std::fs::write(dir.path().join("main.py"), source).unwrap();
    for (version, expected) in [("3.12", vec![4, 5]), ("3.13", vec![3, 4, 5])] {
        let opts = AnalysisOptions {
            python_version: Some(version.into()),
            ..AnalysisOptions::defaults()
        };
        let result = analyze_path_with_options(dir.path(), &opts).unwrap();
        let lines: Vec<_> = result
            .report
            .diagnostics
            .iter()
            .map(|d| d.primary_location.line)
            .collect();
        assert_eq!(lines, expected, "{version}");
    }
}

#[test]
fn user_rules_override_builtin_polling_exemptions() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("main.py"),
        "import threading\nasync def run(e: threading.Event): e.wait(0)\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("pyproject.toml"),
        "[tool.strato.blocking]
add=[{name='threading.Event.wait',help='do not poll',category='other'}]
",
    )
    .unwrap();
    let result = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults()).unwrap();
    assert_eq!(result.report.diagnostics.len(), 1);
    assert!(result.report.diagnostics[0].help.contains("do not poll"));
}

#[test]
fn numeric_hosts_service_names_and_selector_polls() {
    let dir = tempfile::tempdir().unwrap();
    let source = r"import socket as s, selectors
from socket import AI_NUMERICHOST as numeric
async def run(ip: str, sel: selectors.BaseSelector):
    s.getaddrinfo(ip, 0, s.AF_UNSPEC, s.SOCK_STREAM, 0, s.AI_NUMERICHOST)
    s.getaddrinfo(ip, port=443, flags=numeric)
    s.getaddrinfo(ip, 'https', flags=numeric)
    s.getaddrinfo(ip, 443)
    s.getaddrinfo(ip, 0, flags=s.AI_PASSIVE)
    sel.select(0)
    sel.select(timeout=0)
    sel.select()
";
    std::fs::write(dir.path().join("main.py"), source).unwrap();
    let result = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults()).unwrap();
    let lines: Vec<_> = result
        .report
        .diagnostics
        .iter()
        .map(|d| d.primary_location.line)
        .collect();
    assert_eq!(lines, [6, 7, 8, 11]);
}

#[test]
fn smtp_distinguishes_local_setup_from_resolution_delivery_and_offload() {
    let dir = tempfile::tempdir().unwrap();
    let source = r"import asyncio
from smtplib import SMTP as Client, SMTP_SSL
def deliver():
    s = Client()
    s.connect('mail.example')
    s.sendmail('from', ['to'], b'body')
    s.quit()
async def proxy():
    deliver()
async def connect():
    SMTP_SSL('mail.example', local_hostname='local')
    Client('', 25, None)
    Client(local_hostname=None)
async def safe():
    Client(local_hostname='local')
    Client('', 25, 'local')
    SMTP_SSL(host='', local_hostname='local')
    await asyncio.to_thread(deliver)
    class Mock:
        def sendmail(self): pass
    Mock().sendmail()
";
    std::fs::write(dir.path().join("main.py"), source).unwrap();
    let result = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults()).unwrap();
    let lines: Vec<_> = result
        .report
        .diagnostics
        .iter()
        .map(|hit| hit.terminal_location.line)
        .collect();
    assert_eq!(lines, [4, 5, 6, 7, 11, 12, 13]);
}

#[test]
fn smtp_constructor_checks_both_forwarded_arguments_at_each_call() {
    let dir = tempfile::tempdir().unwrap();
    let source = r"import smtplib
def make(host, local):
    return smtplib.SMTP(host, local_hostname=local)
async def local(): make('', 'localhost')
async def remote(): make('relay', 'localhost')
async def dns(): make('', None)
async def options(**kw): smtplib.SMTP(**kw)
";
    std::fs::write(dir.path().join("main.py"), source).unwrap();
    let result = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults()).unwrap();
    let lines: Vec<_> = result
        .report
        .diagnostics
        .iter()
        .map(|hit| hit.intervention_location.line)
        .collect();
    // Shared terminals sort by entry name (dns, remote), then the direct call.
    assert_eq!(lines, [6, 5, 7]);
}

#[test]
fn application_session_operations_require_a_known_receiver_and_inline_execution() {
    let dir = tempfile::tempdir().unwrap();
    let source = r"import asyncio, shutil, smtplib, ssl, websocket, zipfile
def setup():
    ctx = ssl.create_default_context(ssl.Purpose.CLIENT_AUTH)
    ctx.load_cert_chain('cert.pem', 'key.pem')
    with smtplib.SMTP('host') as server:
        server.starttls()
        server.login('user', 'password')
    ws = websocket.WebSocket()
    ws.connect('ws://example.org')
    ws.close()
    shutil.chown('path', user=1)
    with zipfile.ZipFile('archive') as z:
        z.extractall()
async def inline(): setup()
async def safe(other):
    await asyncio.to_thread(setup)
    other.connect()
    other.close()
    other.login()
    other.starttls()
";
    std::fs::write(dir.path().join("main.py"), source).unwrap();
    let result = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults()).unwrap();
    let mut lines: Vec<_> = result
        .report
        .diagnostics
        .iter()
        .map(|d| (d.intervention_location.line, d.terminal_location.line))
        .collect();
    lines.sort_unstable();
    assert_eq!(
        lines,
        [4, 5, 6, 7, 9, 10, 11, 12, 13].map(|line| (14, line))
    );
}

#[test]
fn concrete_blockers_do_not_capture_in_memory_or_unrelated_methods() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("main.py"), r"import io, tempfile, urllib.request, shutil, pwd, asyncio
from importlib.machinery import SourceFileLoader
from oscrypto.asymmetric import generate_pair

async def worker(f: io.BufferedReader, loader: SourceFileLoader, client: urllib.request.OpenerDirector):
    with tempfile.NamedTemporaryFile() as tmp:
        tmp.write(b'hello')
        tmp.flush()
    f.peek(4)
    loader.exec_module(None)
    client.open('https://example.org')
    pwd.getpwnam('user')
    shutil.which('ls')
    generate_pair('rsa')
    f.close()

async def safe(unknown):
    io.BytesIO().write(b'hello')
    io.BytesIO().close()
    unknown.flush()
    await asyncio.to_thread(shutil.which, 'ls')
").unwrap();
    let result = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults()).unwrap();
    let lines: Vec<_> = result
        .report
        .diagnostics
        .iter()
        .map(|d| d.primary_location.line)
        .collect();
    assert_eq!(lines, (6..=15).collect::<Vec<_>>());
}

#[test]
fn context_and_iteration_require_execution_and_file_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let source = r"import asyncio, dask.utils, io, os, ssl, zipfile
async def run(other):
    ssl.create_default_context()
    ssl.create_default_context(cafile=None, cadata='cert')
    ssl.create_default_context(capath='certs')
    zipfile.ZipFile(io.BytesIO())
    zipfile.ZipFile(other)
    dask.utils.tmpfile()
    with dask.utils.tmpfile(extension='zip') as name:
        zipfile.ZipFile(file=name)
    ignored = os.walk('.')
    other.extend(ignored)
    names = (m for m in os.walk('path'))
    ssl.create_default_context(cafile=other)
    list(names)
    await asyncio.to_thread(ssl.create_default_context, cafile='worker.pem')
";
    std::fs::write(dir.path().join("main.py"), source).unwrap();
    let result = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults()).unwrap();
    let mut lines: Vec<_> = result
        .report
        .diagnostics
        .iter()
        .map(|d| d.terminal_location.line)
        .collect();
    lines.sort_unstable();
    assert_eq!(lines, [5, 9, 10, 13]);
}

#[test]
fn filesystem_metadata_and_seek_require_concrete_receivers() {
    let dir = tempfile::tempdir().unwrap();
    let source = r"import asyncio, grp, io, os, pwd
from typing import BinaryIO

async def inspect(path: str, raw: io.FileIO, reader: io.BufferedReader,
                  random: io.BufferedRandom, writer: io.BufferedWriter, text: io.TextIOWrapper):
    pwd.getpwuid(1000)
    grp.getgrgid(1000)
    with os.scandir(path) as entries:
        for entry in entries:
            entry.stat(follow_symlinks=False)
    raw.seek(0)
    reader.seek(0)
    random.seek(1)
    writer.seek(2)
    text.seek(0)

async def quiet(unknown, stream: BinaryIO, entry: os.DirEntry):
    io.BytesIO().seek(0)
    io.StringIO().seek(0)
    unknown.seek(1)
    unknown.stat()
    stream.seek(0)
    await asyncio.to_thread(entry.stat)
    await asyncio.to_thread(pwd.getpwuid, 1000)

def rewind(stream: BinaryIO):
    stream.seek(0)

async def disk(path: str):
    with open(path, 'rb') as source:
        rewind(source)

async def memory():
    rewind(io.BytesIO())
";
    std::fs::write(dir.path().join("main.py"), source).unwrap();
    let result = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults()).unwrap();
    let lines: Vec<_> = result
        .report
        .diagnostics
        .iter()
        .map(|hit| hit.terminal_location.line)
        .collect();
    assert_eq!(lines, [6, 7, 8, 10, 11, 12, 13, 14, 15, 27, 30]);
}

#[test]
fn seek_requires_a_live_handle_after_handoff() {
    let dir = tempfile::tempdir().unwrap();
    let source = r"from typing import BinaryIO
def consume(handle):
    handle.close()

def use(stream: BinaryIO):
    stream.seek(0)
    consume(stream)
    stream.seek(0)

async def check(path):
    with open(path, 'ab+') as f:
        f.write(b'data')
        f.seek(0)
        consume(f)
        f.seek(0)
    with open(path, 'rb') as g:
        use(g)
";
    std::fs::write(dir.path().join("main.py"), source).unwrap();
    let result = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults()).unwrap();
    let mut lines: Vec<_> = result
        .report
        .diagnostics
        .iter()
        .filter(|hit| hit.chain.last().unwrap().function.rsplit('.').next() == Some("seek"))
        .map(|hit| hit.terminal_location.line)
        .collect();
    lines.sort_unstable();
    assert_eq!(lines, [6, 13]);
}

#[test]
fn optional_open_keeps_memory_and_disk_seek_evidence_separate() {
    let dir = tempfile::tempdir().unwrap();
    let source = r"from io import BytesIO

def decode(fp, filename=None):
    if filename:
        fp = open(filename, 'rb')
    fp.seek(0)

async def memory(data):
    decode(BytesIO(data))

async def disk(path):
    with open(path, 'rb') as source:
        decode(source)
";
    std::fs::write(dir.path().join("main.py"), source).unwrap();
    let result = analyze_path_with_options(dir.path(), &AnalysisOptions::defaults()).unwrap();
    let callers: Vec<_> = result
        .report
        .diagnostics
        .iter()
        .filter(|hit| hit.terminal_location.line == 6)
        .map(|hit| hit.chain[0].function.as_str())
        .collect();
    assert_eq!(callers, ["disk"]);
}
