"""Exercise the reviewed kernelspec_model function in the pinned Jupyter snapshot."""

import ast
import asyncio
import glob
import os
import tempfile
import threading
from itertools import product
from pathlib import Path
from types import SimpleNamespace


def patch(source):
    substitutions = (
        ("import glob", "import asyncio, glob"),
        ("def kernelspec_model(", "async def kernelspec_model("),
        ("= kernelspec_model(", "= await kernelspec_model("),
        (
            "if os.path.exists(pjoin(",
            "if await asyncio.to_thread(os.path.exists, pjoin(",
        ),
        ("in glob.glob(pjoin(", "in await asyncio.to_thread(glob.glob, pjoin("),
    )
    for before, after in substitutions:
        if source.count(before) != (2 if before == "= kernelspec_model(" else 1):
            raise ValueError("Unexpected handlers.py source")
        source = source.replace(before, after)
    compile(source, "handlers.py", "exec")
    return source


def helper(source, log):
    def trace(operation):
        def execute(path):
            log.append((operation.__name__, path, threading.get_ident()))
            return operation(path)

        return execute

    (node,) = (
        n
        for n in ast.parse(source).body
        if getattr(n, "name", None) == "kernelspec_model"
    )
    path = SimpleNamespace(
        exists=trace(os.path.exists),
        basename=os.path.basename,
        splitext=os.path.splitext,
    )
    ns = {
        "asyncio": asyncio,
        "os": SimpleNamespace(path=path),
        "glob": SimpleNamespace(glob=trace(glob.glob)),
        "pjoin": os.path.join,
        "url_path_join": lambda *parts: "/".join(parts),
    }
    # Only evaluate the reviewed function, never import the package or its dependencies.
    exec(compile(ast.Module(body=[node], type_ignores=[]), "helper", "exec"), ns)  # noqa: S102
    return ns["kernelspec_model"]


async def check_behavior(original, modified):
    before, after = [], []
    old, new = helper(original, before), helper(modified, after)
    loop = threading.get_ident()
    names = ("kernel.js", "kernel.css", "logo-32.png", "logo-64.svg")
    for flags in product([False, True], repeat=len(names)):
        with tempfile.TemporaryDirectory() as tmp:
            for flag, name in zip(flags, names):
                if flag:
                    (Path(tmp) / name).touch()
            args = (SimpleNamespace(base_url="/"), "test", {"argv": []}, tmp)
            expected = old(*args)
            observed = await new(*args)
            if expected != observed or len(observed["resources"]) != sum(flags):
                raise AssertionError(f"Kernel resources changed for {flags}")
    if [t[:2] for t in before] != [t[:2] for t in after] or len(before) != 48:
        raise AssertionError("Unexpected filesystem operations")
    if any(t[2] != loop for t in before) or any(t[2] == loop for t in after):
        raise AssertionError("Unexpected thread for filesystem operations")
    return {
        "matching_resource_combinations": 16,
        "filesystem_calls_offloaded": len(after),
    }
