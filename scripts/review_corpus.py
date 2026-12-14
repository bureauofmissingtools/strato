"""Validate hand-reviewed sites on two pinned source trees without importing them."""

import argparse
import hashlib
import json
import re
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

# Keys are (terminal filename, line). A positive also requires the correct sink.
# The file hashes pin all analyzed .py sources, including unlabelled code.
ASYNCIO = {
    # Socket setup and file metadata queries run in the coroutine.
    ("base_events.py", 1349): "os.stat",
    ("base_events.py", 1350): "os.remove",
    ("unix_events.py", 309): "os.stat",
    ("unix_events.py", 310): "os.remove",
    ("unix_events.py", 365): "os.fstat",
    ("proactor_events.py", 738): "os.fstat",
    # DNS lookup and two sendfile fallbacks use run_in_executor.
    ("base_events.py", 884): None,
    ("base_events.py", 905): None,
    ("base_events.py", 946): None,
    ("base_events.py", 1254): None,
}
AIOHTTP = {
    # GunicornWebWorker._run calls _create_ssl_context synchronously.
    ("worker.py", 238): "ssl.SSLContext.load_cert_chain",
    ("worker.py", 241): "ssl.SSLContext.load_verify_locations",
    # Response._start reads self._body.size at web_response.py:828.
    # The property calls fstat if the runtime subtype is IOBasePayload.
    ("payload.py", 560): "os.fstat",
    # FileResponse.prepare and _sendfile_fallback offload file access.
    ("web_fileresponse.py", 128): None,
    ("web_fileresponse.py", 228): None,
    ("web_fileresponse.py", 234): None,
    ("web_fileresponse.py", 253): None,
    # StaticResource._handle offloads path resolution and directory checks.
    ("web_urldispatcher.py", 689): None,
}
CORPUS = {
    "asyncio": (
        "3c7da5cbef7021349f6713452b5f7590cdff7056fced8134d58b568ea348de0a",
        ASYNCIO,
    ),
    "aiohttp": (
        "838c7e71b966b4a78ce235548d748a117c24ad2e44049f5d7c81897347abedd0",
        AIOHTTP,
    ),
}


def snapshot(source, destination, fingerprint):
    digest = hashlib.sha256()
    for path in sorted(source.rglob("*.py")):
        relative = path.relative_to(source)
        data = path.read_text(encoding="utf-8").encode()
        digest.update(relative.as_posix().encode() + b"\0" + data + b"\0")
        target = destination / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(data)
    if digest.hexdigest() != fingerprint:
        raise ValueError(
            f"Unreviewed sources in {source} (SHA-256 {digest.hexdigest()})"
        )


def analyze(binary, package):
    start = time.perf_counter()
    result = subprocess.run(
        [
            binary,
            "check",
            package,
            "--no-cache",
            "--output",
            "json",
            "--python-version",
            "3.12",
            "-v",
        ],
        check=False,
        capture_output=True,
        text=True,
    )
    elapsed = 1000 * (time.perf_counter() - start)
    coverage = re.search(r"(\d+) source files, (\d+) unresolved calls", result.stderr)
    if result.returncode not in (0, 1) or not coverage:
        raise RuntimeError(result.stderr)
    report = json.loads(result.stdout)
    return elapsed, report, coverage.groups()


def terminal_location(item):
    # Property and dunder reports point primarily to the implicit invocation.
    for location in item["related_locations"]:
        if location["message"].startswith("blocking call: "):
            return location
    return item["primary_location"]


def review(binary, source, name, repeats):
    fingerprint, labels = CORPUS[name]
    # Isolate each package from site-packages, checkout configs and siblings.
    with tempfile.TemporaryDirectory() as directory:
        package = Path(directory) / name
        (package.parent / "pyproject.toml").write_text(
            "[tool.strato]\n", encoding="utf-8"
        )
        snapshot(source, package, fingerprint)
        first, report, coverage = analyze(binary, package)
        times = [first]
        for _ in range(repeats - 1):
            elapsed, again, counts = analyze(binary, package)
            if again != report or counts != coverage:
                raise RuntimeError(f"Non-reproducible output for {name}")
            times.append(elapsed)
    print(
        f"{name}: {coverage[0]} files, {coverage[1]} unresolved calls, "
        f"{len(report['warnings'])} warnings, median {statistics.median(times):.0f} ms"
    )
    hits = set()
    false_positives = unreviewed = 0
    for item in report["diagnostics"]:
        location = terminal_location(item)
        site = Path(location["file"]).relative_to(name).as_posix(), location["line"]
        sink = item["chain"][-1]["function"]
        if site not in labels:
            status = "unreviewed"
            unreviewed += 1
        elif labels[site] != sink:
            status = "false positive"
            false_positives += 1
        else:
            status = "hit"
            hits.add(site)
        print(f"  {status}: {site[0]}:{site[1]} {sink}")
    positives = {site for site, sink in labels.items() if sink}
    misses = positives - hits
    for site in sorted(misses):
        print(f"  missed: {site[0]}:{site[1]} {labels[site]}")
    print(
        f"  hits={len(hits)}, misses={len(misses)}, negative labels={len(labels) - len(positives)}, "
        f"false positives={false_positives}, unreviewed={unreviewed}"
    )
    known_misses = {("payload.py", 560)} if name == "aiohttp" else set()
    return not (misses - known_misses or false_positives or unreviewed)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("asyncio", type=Path, help="CPython 3.12.3 asyncio directory")
    parser.add_argument("aiohttp", type=Path, help="aiohttp 3.14.5 package directory")
    parser.add_argument("--repeats", type=int, default=5)
    args = parser.parse_args()
    if args.repeats < 1:
        parser.error("repeats must be positive")
    binary = args.binary.resolve(strict=True)
    results = [
        review(binary, getattr(args, name), name, args.repeats) for name in CORPUS
    ]
    return 0 if all(results) else 1


if __name__ == "__main__":
    raise SystemExit(main())
