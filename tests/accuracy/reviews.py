"""Source reviews for the unmodified projects and line-preserving controls."""

from __future__ import annotations

from dataclasses import dataclass
from typing import NamedTuple

# The direct edge is infeasible, but a different call can reach the same
# operation. Test the route without endorsing every downstream diagnostic.
ROUTES = {
    # No address supplied. Only the existing worker can construct a client.
    "distributed": (
        "distributed.worker.get_client",
        "distributed.worker.Worker._get_client",
        "distributed.client.Client.__init__",
    ),
    # Literal provider keys cannot pass the OIDC prefix check.
    "litellm": (
        "litellm.litellm_core_utils.get_llm_provider_logic.get_llm_provider",
        "get_secret_str",
        "get_secret",
    ),
}


class Finding(NamedTuple):
    intervention: int
    terminal: int
    operation: str
    helper: str | tuple[str, ...] = ""
    terminal_file: str = ""  # Empty means the entry's module.
    code: str = ""


def direct(line: int, operation: str) -> Finding:
    return Finding(line, line, operation)


@dataclass(frozen=True)
class Review:
    module: str
    # Each key is an async entry or an exact async prefix for a scoped callee.
    # An empty tuple requires no inline blockers for that entry.
    paths: dict[tuple[str, ...], tuple[Finding, ...]]
    helper_prefix: tuple[str, ...] = ()


# A coroutine in an independent application can run on another thread
# while Home Assistant serves its own loop. The wait must still be visible.
FOREIGN_SOURCE = b"""from homeassistant.helpers import frame

async def foreign_entry():
    frame.report_usage("foreign loop")
"""
FOREIGN_REVIEW = Review(
    "foreign_loop.py",
    {
        ("foreign_entry",): (
            Finding(
                4,
                202,
                "concurrent.futures._base.Future.result",
                "homeassistant.helpers.frame.report_usage",
                "homeassistant/helpers/frame.py",
            ),
        )
    },
)


TELEGRAM = "telegram/_files/file.py"
JUPYTER = "jupyter_server/services/contents/largefilemanager.py"
UPLOAD = ("AsyncLargeFileManager.save", "AsyncLargeFileManager._save_large_file")
SSH = "tracecat/ssh.py"


def local_check(line: int) -> Finding:
    # is_local_file constructs a Path and stats it even for a possible URL.
    return Finding(
        line,
        91,
        "pathlib.Path.is_file",
        "telegram._utils.files.is_local_file",
        "telegram/_utils/files.py",
    )


ORIGINAL = {
    "aiosmtpd": Review(
        "aiosmtpd/handlers.py",
        {
            # Constructing SMTP without a local hostname can do DNS before connect.
            # _deliver sends the message inline and issues QUIT in a finally block.
            ("Proxy.handle_DATA",): tuple(
                Finding(143, line, op, "aiosmtpd.handlers.Proxy._deliver")
                for line, op in [
                    (156, "smtplib.SMTP"),
                    (157, "smtplib.SMTP.connect"),
                    (159, "smtplib.SMTP.sendmail"),
                    (161, "smtplib.SMTP.quit"),
                ]
            ),
        },
    ),
    "python-telegram-bot": Review(
        TELEGRAM,
        {
            # Encrypted local files are read and rewritten. Other local files may
            # be copied. A remote transfer writes synchronously after the await.
            ("File.download_to_drive",): (
                local_check(189),
                direct(195, "pathlib.Path.read_bytes"),
                direct(200, "pathlib.Path.write_bytes"),
                direct(204, "shutil.copyfile"),
                direct(223, "pathlib.Path.write_bytes"),
            ),
            # The caller's buffer at 292 can be in memory. No concrete disk receiver.
            ("File.download_to_memory",): (
                local_check(277),
                direct(281, "pathlib.Path.read_bytes"),
            ),
            ("File.download_as_bytearray",): (
                local_check(349),
                direct(350, "pathlib.Path.read_bytes"),
            ),
        },
    ),
    "uvicorn": Review(
        "uvicorn/server.py",
        {
            # Public startup with no supplied sockets or descriptor and an existing UDS.
            ("Server.startup",): (
                direct(150, "os.path.exists"),
                direct(151, "os.stat"),
                direct(155, "os.chmod"),
            ),
        },
    ),
    "jupyter-server": Review(
        JUPYTER,
        {
            # Noninitial chunks enter the async helper at 117. The symlink branch
            # can read the link. Only f.write at 155 is sent to run_sync.
            UPLOAD: (
                direct(152, "os.path.islink"),
                direct(153, "os.readlink"),
                direct(154, "builtins.open"),
            ),
        },
    ),
    "tracecat": Review(
        SSH,
        {
            # The aiofiles block at 202–204 does not protect directory creation
            # or the permissions change. Startup and both helpers run on workers.
            ("prepare_ssh_key_file",): (
                direct(198, "pathlib.Path.mkdir"),
                direct(207, "os.chmod"),
            ),
            ("temporary_ssh_agent",): (),
            ("add_host_to_known_hosts",): (),
            ("add_ssh_key_to_agent",): (),
        },
    ),
    "starlette": Review(
        "starlette/staticfiles.py",
        {
            # All three lookups and the separate configuration stat are offloaded.
            ("StaticFiles.get_response",): (),
            ("StaticFiles.check_config",): (),
        },
    ),
    "aiofiles": Review(
        "aiofiles/threadpool/__init__.py",
        {
            # partial binds the open alias at 81. The executor invokes it at 92.
            ("_open",): (),
        },
    ),
    "flower": Review(
        "flower/api/tasks.py",
        {
            # The executor receives the wait_results method itself at 139–140.
            # Dynamic Celery task publication is outside this review.
            ("TaskApply.post",): (),
        },
    ),
}


@dataclass(frozen=True)
class Control:
    edits: tuple[tuple[str, str], ...]
    # Replacements for the affected entries, keeping other expectations.
    paths: dict[tuple[str, ...], tuple[Finding, ...]]


# Remove offloading in a temporary copy. A detector that simply skips these
# functions must fail even when the original source has no findings.
INLINE = {
    "aiofiles": Control(
        (("await loop.run_in_executor(executor, cb)", "cb()"),),
        {("_open",): (direct(92, "builtins.open"),)},
    ),
    "starlette": Control(
        (
            (
                "await anyio.to_thread.run_sync(self.lookup_path, path)",
                "self.lookup_path(path)",
            ),
            (
                "await anyio.to_thread.run_sync(os.stat, self.directory)",
                "os.stat(self.directory)",
            ),
        ),
        {
            ("StaticFiles.get_response",): tuple(
                Finding(117, line, op, "starlette.staticfiles.StaticFiles.lookup_path")
                for line, op in [
                    (158, "os.path.realpath"),
                    (159, "os.path.realpath"),
                    (164, "os.stat"),
                ]
            ),
            ("StaticFiles.check_config",): (direct(193, "os.stat"),),
        },
    ),
    "jupyter-server": Control(
        (("await run_sync(f.write, bcontent)", "f.write(bcontent)"),),
        {
            UPLOAD: (
                *ORIGINAL["jupyter-server"].paths[UPLOAD],
                direct(155, "_io.BufferedWriter.write"),
            )
        },
    ),
    "tracecat": Control(
        (
            (
                "await asyncio.to_thread(\n                subprocess.run,",
                "(\n                subprocess.run(",
            ),
            (
                "                timeout=10.0,\n            )",
                "                timeout=10.0,\n            ))",
            ),
        ),
        {("temporary_ssh_agent",): (direct(51, "subprocess.run"),)},
    ),
    "flower": Control(
        (
            (
                "await IOLoop.current().run_in_executor(\n            None, self.wait_results, result, response)",
                "self.wait_results(\n            result, response)",
            ),
        ),
        {
            ("TaskApply.post",): (
                Finding(
                    139, 145, "time.sleep", "flower.api.tasks.TaskApply.wait_results"
                ),
            )
        },
    ),
}

# The result's receiver is dynamic. Isolate callback execution with a known
# blocking operation and check it both behind the executor and inline.
FLOWER_WAIT = (
    "# Wait until task finished and do not raise anything\n        result.get(propagate=False)",
    "import time\n        time.sleep(1)",
)
