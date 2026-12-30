"""Deterministic Strato inputs. Never install or import the projects under analysis."""

from __future__ import annotations

import hashlib
import json
import shutil
import tempfile
import urllib.request
import zipfile
from dataclasses import dataclass
from pathlib import Path, PurePosixPath

HERE = Path(__file__).resolve().parent
PACKAGES = json.loads((HERE / "packages.json").read_bytes())
STACK = (
    "fastapi",
    "starlette",
    "uvicorn",
    "httpx",
    "httpcore",
    "websockets",
    "redis",
    "pydantic",
    "aiobotocore",
    "aiofiles",
    "aiosqlite",
    "arq",
    "apscheduler",
)
CONTROLLED = ("service", "offload", "pipeline", "recursive", "shared-500", "grouped-800")
SAAS = tuple(name for name, pin in PACKAGES.items() if "include" in pin)
APPLICATIONS = tuple(name for name, pin in PACKAGES.items() if "insert_before" in pin)
SUITES = {
    "controlled": CONTROLLED,
    "packages": tuple(name for name in PACKAGES if name not in APPLICATIONS),
    "applications": APPLICATIONS,
    "saas": SAAS,
    "reference": ("shared-500", "stack-500"),
    "all": (*CONTROLLED, "stack-500", *PACKAGES),
}

# Exercise a real change to the graph even in packages with no initial findings.
SNAPSHOT = b"""

async def save_debug_snapshot(path: str, payload: bytes) -> None:
    from pathlib import Path
    Path(path).write_bytes(payload)
"""


@dataclass(frozen=True)
class Project:
    files: dict[str, bytes]
    edit: str
    replacement: bytes
    paths: int | None = None
    flags: tuple[str, ...] = ()


def archive_sources(name: str, fetch: bool) -> dict[str, bytes]:
    return pinned_sources(PACKAGES[name], fetch)


def verify_archive(path: Path, pin: dict) -> None:
    with path.open("rb") as archive:
        if hashlib.file_digest(archive, "sha256").hexdigest() != pin["sha256"]:
            raise ValueError(
                f"SHA-256 mismatch for {path.name}, remove it and retry with --fetch"
            )


def platform_source(path: PurePosixPath, roots: list[str]) -> bool:
    return any(path.is_relative_to(root) for root in roots) and not any(
        part in {"test", "tests", "migrations", "alembic", "conftest.py"}
        or part.startswith("test_")
        or part.endswith("_test.py")
        for part in path.parts
    )


def pinned_sources(pin: dict, fetch: bool) -> dict[str, bytes]:
    url = pin["url"]
    path = HERE / ".wheels" / url.rsplit("/", 1)[1]
    if not path.exists():
        if not fetch:
            raise ValueError(
                f"missing {path.name}, use --fetch to download pinned archives"
            )
        path.parent.mkdir(exist_ok=True)
        # Large monorepos should never need to fit in memory alongside the report.
        with tempfile.TemporaryDirectory(dir=path.parent) as tmp:
            pending = Path(tmp) / "download"
            with urllib.request.urlopen(url, timeout=180) as response, pending.open(
                "wb"
            ) as out:
                shutil.copyfileobj(response, out)
            verify_archive(pending, pin)
            pending.replace(path)
    else:
        verify_archive(path, pin)

    prefix = pin.get("prefix", "")
    files = {}
    with zipfile.ZipFile(path) as archive:
        for member in archive.infolist():
            if not member.filename.startswith(prefix):
                continue
            # Strip the Git archive root, preserving the application package.
            if "include" in pin:
                # Restore the Python import root (e.g. server/polar -> polar).
                key = member.filename[len(prefix) :]
            else:
                key = member.filename.partition("/")[2] if prefix else member.filename
            if not key.endswith((".py", ".pyi")):
                continue
            parts = PurePosixPath(key)
            if (
                parts.is_absolute()
                or ".." in parts.parts
                or str(parts) != key
                or "\\" in key
                or ":" in key
                or key in files
            ):
                raise ValueError(f"unsafe or repeated source path {key!r}")
            if "include" in pin and not platform_source(parts, pin["include"]):
                continue
            files[key] = archive.read(member)
    return files


def service(stack: bool, fetch: bool) -> Project:
    files = {
        "exports/__init__.py": b"",
        "exports/api.py": b"""from fastapi import FastAPI
from .catalog import lookup
from .delivery import send

app = FastAPI()

@app.post("/exports/{key}")
async def export(key: int):
    item = lookup(key)
    return await send(item)
""",
        "exports/catalog.py": b"""import json
from pathlib import Path
from functools import lru_cache

@lru_cache(maxsize=128)
def lookup(key: int):
    return json.loads(Path(f"catalog/{key}.json").read_text())
""",
        "exports/delivery.py": b"""import httpx
from .retry import backoff

async def send(item):
    async with httpx.AsyncClient() as client:
        for attempt in range(3):
            response = await client.post("https://example.org/events", json=item)
            if response.is_success:
                return response.status_code
            backoff(attempt)
        response.raise_for_status()
""",
        "exports/retry.py": b"""import time

def backoff(attempt: int) -> None:
    time.sleep(0.1 * 2**attempt)
""",
        "exports/worker.py": b"""import asyncio
from .catalog import lookup
from .delivery import send
from .retry import backoff

async def replay(ctx, keys: list[int]):
    for key in keys:
        item = await asyncio.to_thread(lookup, key)
        await send(item)
        backoff(0)
""",
    }
    if stack:
        for package in STACK:
            files.update(archive_sources(package, fetch))
    edit = "exports/retry.py"
    return Project(files, edit, files[edit].replace(b"0.1", b"0.25"))


def make_project(name: str, fetch: bool = False) -> Project:
    if name in PACKAGES:
        files = archive_sources(name, fetch)
        edit = PACKAGES[name]["edit"]
        source = files[edit]
        if name in APPLICATIONS:
            marker = PACKAGES[name]["insert_before"].encode() + b"\n"
            if source.count(marker) != 1:
                raise ValueError(f"expected a unique edit site in {edit}")
            indent = marker[: len(marker) - len(marker.lstrip())]
            change = indent + b'with open("debug.log", "a") as log:\n'
            change += indent + b'    log.write("checkpoint")\n'
            return Project(files, edit, source.replace(marker, change + marker))
        return Project(files, edit, source + SNAPSHOT)
    if name in ("service", "stack-500"):
        return service(name == "stack-500", fetch)

    files = {"retry.py": b"import time\n\ndef backoff():\n    time.sleep(0.1)\n"}
    flags = ()
    if name in ("shared-500", "grouped-800", "offload"):
        count = {"shared-500": 499, "grouped-800": 800, "offload": 100}[name]
        for i in range(count):
            call = "await asyncio.to_thread(backoff)" if name == "offload" else "backoff()"
            files[f"job_{i}.py"] = (
                f"import asyncio\nfrom retry import backoff\n\nasync def job_{i}():\n    {call}\n"
            ).encode()
        if name == "shared-500":
            flags = ("--all-paths",)
        paths = 0 if name == "offload" else count
    elif name == "pipeline":
        for i in range(64):
            target = "retry import backoff" if i == 0 else f"stage_{i - 1} import process"
            files[f"stage_{i}.py"] = (
                f"from {target} as previous\n\ndef process():\n    previous()\n"
            ).encode()
        files["worker.py"] = b"from stage_63 import process\n\nasync def ingest():\n    process()\n"
        paths = 1
    elif name == "recursive":
        files["tree.py"] = b"""from retry import backoff

def visit(node):
    if node.pending:
        backoff()
    else:
        walk(node.children)

def walk(nodes):
    for child in nodes:
        visit(child)

async def refresh(root):
    visit(root)
"""
        paths = 1
    else:
        raise ValueError(f"unknown case {name}")
    return Project(files, "retry.py", files["retry.py"].replace(b"0.1", b"0.25"), paths, flags)
