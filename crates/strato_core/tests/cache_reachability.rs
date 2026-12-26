//! Verify cache hits only after the same process has completed the fill.
use std::fs;
use strato_core::{AnalysisOptions, analyze_path_with_options};

fn paths(root: &tempfile::TempDir) -> Vec<(String, usize)> {
    let opts = AnalysisOptions {
        public_api: true,
        ..AnalysisOptions::defaults()
    };
    let report = analyze_path_with_options(root.path(), &opts)
        .unwrap()
        .report;
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    let mut hits = report
        .diagnostics
        .into_iter()
        .map(|d| (d.chain[0].function.clone(), d.intervention_location.line))
        .collect::<Vec<_>>();
    hits.sort();
    hits
}

#[test]
fn only_completed_same_process_calls_warm_their_successors() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("main.py"),
        r"import asyncio
from functools import cache as remember
import os
@remember
def check():
    return os.path.isfile('x')
@remember
def by_key(key):
    return os.path.exists(key)
def prime():
    check()
def read():
    return check()
async def warm():
    await asyncio.to_thread(check)
    read()
async def worker():
    await asyncio.get_running_loop().run_in_executor(None, prime)
    read()
async def cold():
    read()
async def repeated():
    check()
    read()
async def simultaneous():
    await asyncio.gather(asyncio.to_thread(check), asyncio.sleep(0, result=read()))
    read()
async def caught():
    await asyncio.gather(asyncio.to_thread(check), return_exceptions=True)
    read()
async def fire():
    asyncio.create_task(asyncio.to_thread(check))
    read()
async def conditional(flag):
    if flag:
        await asyncio.to_thread(check)
    read()
async def different():
    await asyncio.to_thread(by_key, 'a')
    by_key('b')
async def process(pool):
    await asyncio.get_running_loop().run_in_executor(pool, check)
    read()
async def failed():
    try:
        await asyncio.to_thread(prime)
    except Exception:
        pass
    read()
async def mixed(flag):
    if flag:
        read()
    await asyncio.to_thread(check)
    read()
",
    )
    .unwrap();
    assert_eq!(
        paths(&dir),
        [
            ("caught".into(), 30),
            ("cold".into(), 21),
            ("conditional".into(), 37),
            ("different".into(), 40),
            ("failed".into(), 49),
            ("fire".into(), 33),
            ("mixed".into(), 52),
            ("process".into(), 43),
            ("repeated".into(), 23),
            ("simultaneous".into(), 26),
        ]
    );
}

#[test]
fn invalidation_and_shadowing_are_conservative() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("probe.py"),
        r"from functools import cache
import time
@cache
def read():
    time.sleep(1)
def prime():
    read()
",
    )
    .unwrap();
    let path = dir.path().join("main.py");
    let source = r"import asyncio
from probe import read as probe, prime
async def run():
    await asyncio.to_thread(prime)
    probe()
";
    fs::write(&path, source).unwrap();
    assert_eq!(paths(&dir), []);
    fs::write(
        &path,
        source.replace("    probe()", "    probe.cache_clear()\n    probe()"),
    )
    .unwrap();
    assert_eq!(paths(&dir), [("run".into(), 6)]);
    fs::write(&path, source).unwrap();
    fs::write(
        dir.path().join("probe.py"),
        r"import time
def cache(f):
    return f
@cache
def read():
    time.sleep(1)
def prime():
    read()
",
    )
    .unwrap();
    assert_eq!(paths(&dir), [("run".into(), 5)]);
}

#[test]
fn framework_warmth_requires_the_barrier_and_stays_with_the_caller() {
    let dir = tempfile::tempdir().unwrap();
    let package = dir.path().join("homeassistant");
    for sub in ["", "components", "helpers"] {
        let path = package.join(sub);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("__init__.py"), "").unwrap();
    }
    fs::write(
        dir.path().join("main.py"),
        r"from homeassistant.components.app import request
async def external():
    await request()
",
    )
    .unwrap();
    fs::write(
        package.join("core.py"),
        r"import asyncio
class HomeAssistant:
    def __init__(self):
        self.loop = asyncio.get_running_loop()
    def async_add_executor_job(self, target):
        return self.loop.run_in_executor(None, target)
",
    )
    .unwrap();
    fs::write(
        package.join("helpers/frame.py"),
        "def async_setup(hass): pass\n",
    )
    .unwrap();
    fs::write(
        package.join("components/app.py"),
        r"from functools import cache
import os
@cache
def probe():
    return os.path.exists('flag')
async def request():
    probe()
async def sibling():
    probe()
",
    )
    .unwrap();
    let bootstrap = package.join("bootstrap.py");
    let source = r"import asyncio
from homeassistant.core import HomeAssistant
from homeassistant.helpers import frame
from homeassistant.components.app import request, sibling, probe

def prime():
    probe()
async def async_load_base_functionality(hass: HomeAssistant):
    frame.async_setup(hass)
    await asyncio.gather(hass.async_add_executor_job(prime), sibling())
async def async_from_config_dict(hass: HomeAssistant):
    await async_load_base_functionality(hass)
    await request()
";
    fs::write(&bootstrap, source).unwrap();
    let callers = || {
        paths(&dir)
            .into_iter()
            .map(|(name, line)| format!("{name}@{line}"))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        callers(),
        [
            "async_from_config_dict@9",
            "async_load_base_functionality@9",
            "external@7",
            "sibling@9"
        ]
    );
    fs::write(
        &bootstrap,
        source.replace("await asyncio.gather", "asyncio.gather"),
    )
    .unwrap();
    assert_eq!(
        callers(),
        [
            "async_from_config_dict@7",
            "async_from_config_dict@9",
            "async_load_base_functionality@9",
            "external@7",
            "request@7",
            "sibling@9"
        ]
    );
}
