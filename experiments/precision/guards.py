"""Expose manually reviewed facts as Boolean parameters in disposable copies.

These are instrumentation patches for pinned wheels. The analyzer sees both
branches. Only the callers supply constants. The control supplies facts that
leave all target branches possible. Never execute the modified packages.
"""

import ast


def patch(root, file, edits):
    path = root / file
    lines = path.read_text().splitlines(keepends=True)
    for line, old, new in edits:
        if lines[line - 1].count(old) != 1:
            raise ValueError(f"Unexpected source in {file} at {line}")
        lines[line - 1] = lines[line - 1].replace(old, new)
    source = "".join(lines)
    ast.parse(source)
    path.write_text(source)


def discord_py(root, control):
    # A fresh BytesIO satisfies isinstance(fp, io.IOBase) in File.__init__.
    patch(
        root,
        "discord/file.py",
        [
            (87, "spoiler: bool", "stream: bool = False, spoiler: bool"),
            (90, "isinstance(fp, io.IOBase)", "stream"),
        ],
    )
    for file, line in [("asset", 174), ("message", 413)]:
        patch(
            root,
            f"discord/{file}.py",
            [
                (
                    line,
                    "File(io.BytesIO(data),",
                    f"File(io.BytesIO(data), stream={not control},",
                ),
            ],
        )


def asyncssh(root, control):
    # The destination stays the same through _begin_copy and recursive _copy.
    # Only get and mget pass local_fs. Other callers pass SFTPClient.self.
    patch(
        root,
        "asyncssh/sftp.py",
        [
            (4207, "depth: int = 0", "depth: int = 0, *, local: bool"),
            (
                4333,
                "remote_only: bool = False",
                "remote_only: bool = False, *, local: bool",
            ),
            (4264, "depth + 1)", "depth + 1, local=local)"),
            (4416, "remote_only)", "remote_only, local=local)"),
            *(
                (line, "if isinstance(dstfs, LocalFS):", "if local:")
                for line in (4233, 4275, 4290)
            ),
            *(
                (line, ")", f", local={control or line in (4530, 4779)})")
                for line in (4530, 4641, 4756, 4779, 4802, 4826)
            ),
        ],
    )


def aiobotocore(root, control):
    # The only synchronous call at 328 is in the else branch. The receiver's
    # verify field is falsey and the proxy dict is empty. Expose the implicit
    # zero-trip comprehension as an explicit guard, keeping all line numbers.
    patch(
        root,
        "aiobotocore/httpxsession.py",
        [
            (
                280,
                "dict[str, str]",
                "dict[str, str], *, verifying: bool, proxies: bool",
            ),
            (
                328,
                "self._proxy_urls)",
                f"self._proxy_urls, verifying={control}, proxies={control})",
            ),
            (286, "_build_ssl_context()", "_build_ssl_context(verifying)"),
            (220, "(self)", "(self, verifying: bool)"),
            (222, "_build_verify_context()", "_build_verify_context(verifying)"),
            (205, "(self)", "(self, verifying: bool = True)"),
            (208, "self._verify", "verifying"),
            (288, "#", "proxy_ssl_contexts = {}  #"),
            (289, "#", "if proxies:  #"),
            (290, "proxy_ssl_contexts =", "    proxy_ssl_contexts ="),
        ],
    )
