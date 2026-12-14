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
    let mut modules = std::collections::BTreeSet::from(["urllib.request", "http.client"]);
    for name in database.entries.keys() {
        modules.insert(name.split_once('.').unwrap().0);
    }
    let mut source = String::new();
    for module in modules {
        writeln!(source, "import {module}").unwrap();
    }
    source.push_str("async def handler():\n");
    let first = source.lines().count() + 1;
    // This checks symbol resolution only. No generated call is executed.
    for (name, entry) in &database.entries {
        assert!(
            appendix.contains(&format!("| `{name}` | {} |", entry.help)),
            "{name}"
        );
        let (owner, member) = name.rsplit_once('.').unwrap();
        let class = owner.rsplit('.').next().unwrap();
        if owner == "socket.socket" || class.starts_with(char::is_uppercase) {
            writeln!(source, "    {owner}().{member}()").unwrap();
        } else {
            writeln!(source, "    {name}()").unwrap();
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
