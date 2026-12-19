"""Validate hand-reviewed sites on pinned source trees without importing them."""

import argparse
import hashlib
import json
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

# Keys are (terminal filename, line). A positive also requires the correct sink.
# The file hashes pin all analyzed .py sources, including unlabelled code.
ASYNCIO = {
    ("base_events.py", 608): "threading.Thread.join",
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
# HTTPX must only reach fstat via a request with content to encode. Both
# transports provide a constructed response stream, as do redirect requests.
HTTPX = {("_utils.py", 104): "os.fstat"}
FORBIDDEN_HTTPX_ROUTES = {
    ("_transports/asgi.py", 187),
    ("_transports/default.py", 398),
    ("_client.py", 485),
}
TORNADO = {
    ("platform/asyncio.py", 521): "threading.Thread.join",
    ("platform/asyncio.py", 579): None,  # explicitly nonblocking wake-up socket
    ("iostream.py", 1238): None,
    ("netutil.py", 124): "socket.getaddrinfo",
    ("netutil.py", 322): None,  # AI_NUMERICHOST with numeric port
    ("netutil.py", 640): "ssl.SSLContext.load_cert_chain",
    ("netutil.py", 650): "ssl.SSLContext.load_verify_locations",
    ("tcpserver.py", 143): None,
    ("tcpserver.py", 147): None,
    ("web.py", 3272): "os.path.isdir",
    ("web.py", 3319): "os.stat",
    ("web.py", 3399): "os.path.realpath",
    ("web.py", 3405): "os.path.realpath",
    ("web.py", 3446): "builtins.open",
    ("web.py", 3457): "_io.BufferedReader.read",
    ("web.py", 3511): "os.stat",
}
UVICORN = {
    ("config.py", 131): "ssl.SSLContext.load_cert_chain",
    ("config.py", 134): "ssl.SSLContext.load_verify_locations",
    ("server.py", 169): "os.path.exists",
    ("server.py", 170): "os.stat",
    ("server.py", 174): "os.chmod",
}
STARLETTE = {
    ("datastructures.py", 475): None,  # memory-backed branch
    ("datastructures.py", 479): None,
    ("testclient.py", 599): "concurrent.futures._base.Future.result",
    ("testclient.py", 614): "concurrent.futures._base.Future.result",
}
WEBSOCKETS = {
    ("asyncio/client.py", 633): None,  # asyncio.sleep
    ("asyncio/server.py", 448): None,
    ("asyncio/connection.py", 815): None,
}

CORPUS = {
    "httpx": (
        "6b49d3bb7f0aa995da547e8a2532f9b36137d319d952fd507292d6408758040f",
        HTTPX,
    ),
    "tornado": (
        "6b71092dace9489c05f0f766d91ce2541efed803329dfa3eb985961784106f0d",
        TORNADO,
    ),
    "uvicorn": (
        "0bea66f7acec47d97a7c0cb0198d1288f214ccdb1155026d950bdeb06557856f",
        UVICORN,
    ),
    "starlette": (
        "1c8b5d2955c1f4c053a422dcd0ef7b86088ee9738bf1cb8d68ef5eb0afd66a1f",
        STARLETTE,
    ),
    "websockets": (
        "de24cad02a00a1011d6ec7fca115e8656ac0e54c65c739c38d392c49ef719839",
        WEBSOCKETS,
    ),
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
            "--all-paths",
        ],
        check=False,
        capture_output=True,
        text=True,
    )
    elapsed = 1000 * (time.perf_counter() - start)
    if result.returncode not in (0, 1):
        raise RuntimeError(result.stderr)
    report = json.loads(result.stdout)
    coverage = report["coverage"]
    if coverage["failed_files"] or len(coverage["analyzed_files"]) != len(
        list(package.rglob("*.py"))
    ):
        raise RuntimeError(f"Incomplete analysis of {package}")
    return elapsed, report


def review(binary, source, name, repeats, model=None):
    fingerprint, labels = CORPUS[name]
    # Isolate each package from site-packages, checkout configs and siblings.
    with tempfile.TemporaryDirectory() as directory:
        package = Path(directory) / name
        (package.parent / "pyproject.toml").write_text(
            model.read_text(encoding="utf-8") if model else "[tool.strato]\n",
            encoding="utf-8",
        )
        snapshot(source, package, fingerprint)
        first, report = analyze(binary, package)
        coverage = report["coverage"]
        times = [first]
        for _ in range(repeats - 1):
            elapsed, again = analyze(binary, package)
            if again != report:
                raise RuntimeError(f"Non-reproducible output for {name}")
            times.append(elapsed)
    if model:
        print(f"Applied {model.name}: {coverage['property_dispatch']}")
    print(
        f"{name}: {coverage['source_files']} files, {coverage['unresolved_calls']} unresolved calls, "
        f"{len(report['warnings'])} warnings, median {statistics.median(times):.0f} ms"
    )
    hits = set()
    false_positives = unreviewed = 0
    for item in report["diagnostics"]:
        location = item["terminal_location"]
        site = Path(location["file"]).relative_to(name).as_posix(), location["line"]
        sink = item["chain"][-1]["function"]
        primary = item["primary_location"]
        origin = Path(primary["file"]).relative_to(name).as_posix(), primary["line"]
        if name == "httpx" and origin != ("_client.py", 378):
            cause = "infeasible" if origin in FORBIDDEN_HTTPX_ROUTES else "unreviewed"
            print(f"  {cause} HTTPX path via {origin}")
            false_positives += 1
        if (
            model
            and site == ("payload.py", 560)
            and (origin != ("web_response.py", 828) or item["code"] != "STRATO003")
        ):
            print(f"  unexpected file payload path via {origin}")
            false_positives += 1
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
    known_misses = {("payload.py", 560)} if name == "aiohttp" and not model else set()
    return not (misses - known_misses or false_positives or unreviewed)


def check_payload_dispatch(binary, source):
    """Supply concrete callers beside the pinned, unmodified aiohttp sources."""
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        snapshot(source, root / "aiohttp", CORPUS["aiohttp"][0])
        (root / "pyproject.toml").write_text("[tool.strato]\n", encoding="utf-8")
        (root / "entry.py").write_text(
            """from aiohttp.payload import BufferedReaderPayload, BytesIOPayload, Payload, PAYLOAD_REGISTRY

class Response:
    def __init__(self, body: Payload):
        self.body = body

    async def send(self):
        return self.body.size

async def disk(file):
    return await Response(BufferedReaderPayload(file)).send()

async def buffer(stream):
    return await Response(BytesIOPayload(stream)).send()

async def unknown(body: Payload):
    return await Response(body).send()

async def registry(value):
    return await Response(PAYLOAD_REGISTRY.get(value)).send()
""",
            encoding="utf-8",
        )
        _, report = analyze(binary, root)
    paths = [
        (d["code"], [link["function"] for link in d["chain"]])
        for d in report["diagnostics"]
        if d["primary_location"]["file"] == "entry.py"
    ]
    expected = [
        (
            "STRATO003",
            ["disk", "Response.send", "aiohttp.payload.IOBasePayload.size", "os.fstat"],
        )
    ]
    if paths != expected:
        raise RuntimeError(f"Unexpected aiohttp receiver dispatch: {paths}")
    print(
        "aiohttp concrete callers: file getter detected, buffer and unknown inputs clear"
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument(
        "asyncio", type=Path, nargs="?", help="CPython 3.12.3 asyncio directory"
    )
    parser.add_argument(
        "--packages",
        type=Path,
        help="directory populated from scripts/corpus-requirements.txt",
    )
    parser.add_argument(
        "aiohttp", type=Path, nargs="?", help="aiohttp 3.14.5 package directory"
    )
    parser.add_argument("--repeats", type=int, default=5)
    args = parser.parse_args()
    if args.repeats < 1:
        parser.error("repeats must be positive")
    binary = args.binary.resolve(strict=True)
    sources = {
        name: getattr(args, name)
        for name in ("asyncio", "aiohttp")
        if getattr(args, name)
    }
    if args.packages:
        sources.update(
            {name: args.packages / name for name in CORPUS if name != "asyncio"}
        )
    if not sources:
        parser.error("provide source paths or --packages")
    results = [
        review(binary, source, name, args.repeats) for name, source in sources.items()
    ]
    if "aiohttp" in sources:
        check_payload_dispatch(binary, sources["aiohttp"])
        # The subtype isn't statically recoverable from the dynamic registry.
        # Require the full path when the deployment supplies the missing fact.
        results.append(
            review(
                binary,
                sources["aiohttp"],
                "aiohttp",
                args.repeats,
                Path(__file__).with_name("aiohttp-file-payload.toml"),
            )
        )
    return 0 if all(results) else 1


if __name__ == "__main__":
    raise SystemExit(main())
