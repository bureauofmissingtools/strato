"""Run selected original discord.py methods against fake bytes and a mock open."""

import __future__

import ast
import asyncio
import io
import os
from types import SimpleNamespace
from unittest.mock import mock_open


async def check(root):
    def definition(file, *names):
        node = ast.parse((root / "discord" / f"{file}.py").read_text())
        for name in names:
            node = next(n for n in node.body if getattr(n, "name", None) == name)
        return node

    opened = mock_open(read_data=b"")
    namespace = {"io": io, "os": os, "open": opened, "MISSING": object()}

    def load(*nodes):
        # Only use the hash-checked wheel from run.py. Skip module imports.
        tree = ast.Module(body=list(nodes), type_ignores=[])
        code = compile(
            tree, "discord probe", "exec", flags=__future__.annotations.compiler_flag
        )
        exec(code, namespace)  # noqa: S102

    file = definition("file", "File")
    file.body = [
        n for n in file.body if getattr(n, "name", None) in ("__init__", "close")
    ]
    load(definition("file", "_strip_spoiler"), file)

    async def read(**kwargs):
        return b"data"

    fake = SimpleNamespace(read=read, description=None)
    for module, cls in [("asset", "AssetMixin"), ("message", "Attachment")]:
        load(definition(module, cls, "to_file"))
        result = await namespace["to_file"](fake, filename="test")
        if result.fp.read() != b"data":
            raise ValueError("Unexpected file contents")
        result.close()
        opened.assert_not_called()
    namespace["File"]("test").close()
    opened.assert_called_once_with("test", "rb")
    print(
        "discord.py probe passed. Both to_file calls skipped open. A path used it once."
    )


def run(root):
    asyncio.run(check(root))
