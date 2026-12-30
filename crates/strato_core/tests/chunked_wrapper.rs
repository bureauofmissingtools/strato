//! An imported stream wrapper establishes disk provenance only for the
//! unmodified inherited constructor and the caller supplying a binary file.
use std::fs;
use strato_core::{AnalysisOptions, analyze_path_with_options};

fn read_entries(dir: &tempfile::TempDir) -> Vec<String> {
    let options = AnalysisOptions {
        public_api: true,
        group_by_site: false,
        ..AnalysisOptions::defaults()
    };
    analyze_path_with_options(dir.path(), &options)
        .unwrap()
        .report
        .diagnostics
        .into_iter()
        .filter(|d| d.chain.last().unwrap().function == "io.BufferedReader.read")
        .map(|d| d.chain[0].function.clone())
        .collect()
}

#[test]
fn chunked_reads_require_a_proven_file_and_unmodified_constructor() {
    let dir = tempfile::tempdir().unwrap();
    let source = r"
from botocore.httpchecksum import AwsChunkedWrapper as Base
import io

class Upload(Base):
    async def read(self):
        return self._raw.read(self._chunk_size)

class Reinitialized(Base):
    def __init__(self, source):
        self._raw = io.BytesIO()
        self._chunk_size = 16
    async def read(self):
        return self._raw.read(self._chunk_size)

class Rebound(Base):
    async def read(self):
        self._raw = io.BytesIO()
        return self._raw.read(self._chunk_size)

async def disk(path):
    with open(path, 'rb') as body:
        return await Upload(body).read()

async def memory():
    return await Upload(io.BytesIO(b'abc')).read()

async def unknown(body):
    return await Upload(body).read()

async def alternatives(path):
    with open(path, 'rb') as body:
        await Reinitialized(body).read()
        await Rebound(body).read()
        await Upload(body, chunk_size=0).read()
        upload = Upload(body)
        upload._raw = io.BytesIO()
        await upload.read()
";
    fs::write(dir.path().join("main.py"), source).unwrap();
    assert_eq!(read_entries(&dir), ["disk"]);

    let local = dir.path().join("botocore");
    fs::create_dir(&local).unwrap();
    fs::write(local.join("__init__.py"), "").unwrap();
    fs::write(
        local.join("httpchecksum.py"),
        "import io\nclass AwsChunkedWrapper:\n    def __init__(self, raw):\n        self._raw = io.BytesIO()\n        self._chunk_size = 8\n",
    )
    .unwrap();
    assert_eq!(read_entries(&dir), Vec::<String>::new());
}
