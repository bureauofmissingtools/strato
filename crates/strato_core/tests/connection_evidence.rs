//! A lazy resource must reach this invocation on this thread.
use std::fs;
use strato_core::{AnalysisOptions, analyze_path_with_options};

const SOURCE: &str = r#"
import asyncio
import sqlite3

class Service:
    def __init__(self):
        self.repo = Repo(self)
    def prepare(self, resource):
        resource.execute("PRAGMA cache_size = 1000")

class Repo:
    def __init__(self, owner):
        self.owner = owner
        self.cached = None

    def open(self):
        db = sqlite3.connect("data.db")
        return db

    async def invoke(self, fn):
        if self.cached is None:
            self.cached = self.open()
            self.owner.prepare(self.cached)
        return fn(self.cached)

    async def run(self, limited=False):
        def query(resource):
            cursor = resource.cursor()
            cursor.execute("SELECT * FROM data")
            if limited:
                return cursor.fetchmany(10)
            return cursor.fetchall()
        return await self.invoke(query)

    async def worker(self):
        def query(resource):
            resource.execute("SELECT 1")
        return await asyncio.to_thread(query, self.cached)

    async def unknown(self, arg):
        def query(resource):
            resource.execute("SELECT 1")
        return query(arg)
"#;

fn paths(source: &str) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("pyproject.toml"), "[tool.strato]\n").unwrap();
    fs::write(dir.path().join("main.py"), source).unwrap();
    let options = AnalysisOptions {
        group_by_site: false,
        ..AnalysisOptions::defaults()
    };
    let output = analyze_path_with_options(dir.path(), &options).unwrap();
    assert!(
        output.report.warnings.is_empty(),
        "{:?}",
        output.report.warnings
    );
    let mut paths = output
        .report
        .diagnostics
        .into_iter()
        .filter(|d| d.chain.last().unwrap().function.starts_with("sqlite3."))
        .map(|d| {
            format!(
                "{} {}",
                d.chain[0].function,
                d.chain.last().unwrap().function
            )
        })
        .collect::<Vec<_>>();
    paths.sort();
    paths
}

#[test]
fn inline_callback_and_constructor_owner_receive_evidence() {
    assert_eq!(
        paths(SOURCE),
        [
            "Repo.run sqlite3.Connection.execute",
            "Repo.run sqlite3.Cursor.execute",
            "Repo.run sqlite3.Cursor.fetchall",
            "Repo.run sqlite3.Cursor.fetchmany",
            "Repo.run sqlite3.connect",
        ]
    );
}

#[test]
fn unknown_constructor_owner_cannot_change_the_callback_type() {
    let paths = paths(&format!("{SOURCE}\ndef other(owner): return Repo(owner)\n"));
    assert!(
        paths.iter().any(|p| p.ends_with("Cursor.execute")),
        "{paths:?}"
    );
    assert!(
        !paths.iter().any(|p| p.ends_with("Connection.execute")),
        "{paths:?}"
    );
}

#[test]
fn competing_writes_and_custom_factories_do_not_prove_a_connection() {
    for source in [
        format!("{SOURCE}\n    def reset(self, obj): self.cached = obj\n"),
        SOURCE.replace(
            "def open(self):",
            "def open(self):\n        if custom: return custom()",
        ),
        SOURCE.replace("if self.cached is None:", "if False:"),
        SOURCE.replace("\"data.db\"", "\"data.db\", factory=custom"),
        SOURCE.replace(
            "import sqlite3",
            "class sqlite3:\n    def connect(path): return None",
        ),
    ] {
        let paths = paths(&source);
        assert!(
            paths.iter().all(|p| p.ends_with("sqlite3.connect")),
            "{paths:?}"
        );
    }
}

#[test]
fn callback_guard_respects_the_enclosing_default() {
    let paths = paths(&format!(
        "{SOURCE}\n    async def default(self): return await self.run()\n"
    ));
    assert!(
        paths
            .iter()
            .any(|p| p == "Repo.default sqlite3.Cursor.fetchall"),
        "{paths:?}"
    );
    assert!(
        !paths
            .iter()
            .any(|p| p == "Repo.default sqlite3.Cursor.fetchmany"),
        "{paths:?}"
    );
}

#[test]
fn a_rebound_capture_is_not_the_original_argument() {
    let source = SOURCE.replace(
        "return await self.invoke(query)",
        "limited = True\n        return await self.invoke(query)",
    );
    let paths = paths(&format!(
        "{source}\n    async def default(self): return await self.run()\n"
    ));
    assert!(
        paths
            .iter()
            .any(|p| p == "Repo.default sqlite3.Cursor.fetchmany"),
        "{paths:?}"
    );
}
