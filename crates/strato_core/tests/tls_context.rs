//! TLS setup needs evidence of the context and a file-backed operation.
use std::fs;
use strato_core::{AnalysisOptions, analyze_path_with_options};

fn paths(dir: &tempfile::TempDir, source: &str) -> Vec<String> {
    fs::write(dir.path().join("main.py"), source).unwrap();
    let options = AnalysisOptions {
        public_api: true,
        group_by_site: false,
        ..AnalysisOptions::defaults()
    };
    let mut paths: Vec<_> = analyze_path_with_options(dir.path(), &options)
        .unwrap()
        .report
        .diagnostics
        .iter()
        .map(|d| {
            d.chain
                .iter()
                .map(|link| link.function.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    paths.sort();
    paths
}

#[test]
fn file_loaders_need_a_known_context_on_every_branch() {
    let dir = tempfile::tempdir().unwrap();
    // Keep a locally installed urllib3 out of the unresolved import case.
    let env = dir.path().join(".venv");
    fs::create_dir_all(env.join(if cfg!(windows) {
        "Lib/site-packages"
    } else {
        "lib/python3.12/site-packages"
    }))
    .unwrap();
    fs::write(
        env.join("pyvenv.cfg"),
        "home = /mock-python/bin\nversion = 3.12.0\ninclude-system-site-packages = false\n",
    )
    .unwrap();
    let source = r"
from urllib3.util.ssl_ import create_urllib3_context as factory

def build(enabled):
    if not enabled:
        return None
    return factory()

def maybe(flag, obj):
    if flag:
        return factory()
    return obj

async def direct():
    factory().load_cert_chain('cert.pem')

async def wrapped(enabled):
    context = build(enabled)
    if context:
        context.load_verify_locations(cafile='bundle.pem')
        context.load_verify_locations(cadata='inline')

async def ambiguous(flag, other):
    context = maybe(flag, other)
    context.load_cert_chain('example.pem')

async def shadow(factory):
    factory().load_cert_chain('example.pem')

async def mixed(enabled, other):
    context = build(enabled)
    if not enabled:
        context = other
    context.load_cert_chain('example.pem')
";
    assert_eq!(
        paths(&dir, source),
        [
            "direct ssl.SSLContext.load_cert_chain",
            "wrapped ssl.SSLContext.load_verify_locations"
        ]
    );
    let package = dir.path().join("urllib3");
    fs::create_dir_all(package.join("util")).unwrap();
    fs::write(package.join("__init__.py"), "").unwrap();
    fs::write(package.join("util/__init__.py"), "").unwrap();
    fs::write(
        package.join("util/ssl_.py"),
        "def create_urllib3_context(): pass\n",
    )
    .unwrap();
    assert_eq!(paths(&dir, source), Vec::<String>::new());
}

#[test]
fn inherited_entry_uses_only_the_local_subclass_resource() {
    let dir = tempfile::tempdir().unwrap();
    let source = r"
import ssl

class Certificates:
    def get(self):
        context = ssl.create_default_context()
        context.load_cert_chain('client.pem')

class Transport:
    async def connect(self): self.options()
    def options(self): pass

class Client(Transport):
    def __init__(self):
        self.certs: Certificates = Certificates()
        super().__init__()
    def options(self):
        super().options()
        self.certs.get()

class Resets(Transport):
    def __init__(self): self.certs = None
    async def start(self): self.options()
    def options(self): pass

class ResetClient(Resets):
    def __init__(self):
        self.certs: Certificates = Certificates()
        super().__init__()
    def options(self): self.certs.get()

class Replaced(Transport):
    def __init__(self):
        self.certs: Certificates = Certificates()
        self.certs = None
    def options(self): self.certs.get()

class Other(Transport):
    def __init__(self):
        self.certs: Certificates = Certificates()
    def options(self): self.certs.get()
    async def connect(self): pass

async def plain(): await Transport().connect()
async def unknown(channel: Transport): await channel.connect()
";
    assert_eq!(
        paths(&dir, source),
        ["Transport.connect Client.options Certificates.get ssl.SSLContext.load_cert_chain"]
    );
}
