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
    intervention_file: str = ""  # An async helper may live in another module.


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


# Only these callers can reach the three probes before the executor finishes.
# Each public suffix of the YAML package route is an independent API entry.
DOCKER = "homeassistant.util.package.is_docker_env"
IMAGE = "homeassistant.util.system_info.is_official_image"
PROBES = {
    ("homeassistant/util/package.py", 35): (DOCKER, "pathlib.Path.exists"),
    ("homeassistant/util/package.py", 36): (DOCKER, "pathlib.Path.exists"),
    ("homeassistant/util/system_info.py", 12): (DOCKER, IMAGE, "os.path.isfile"),
}


def home_assistant_probes():
    requirements = "homeassistant/requirements.py"
    config = "homeassistant/config.py"
    yaml_route = (
        ("homeassistant/runner.py", "setup_and_run_hass"),
        ("homeassistant/bootstrap.py", "async_setup_hass"),
        (config, "async_hass_config_yaml"),
        (config, "merge_packages_config"),
        (requirements, "async_get_integration_with_requirements"),
        (requirements, "RequirementsManager.async_get_integration_with_requirements"),
        (requirements, "RequirementsManager._async_process_integration"),
        (requirements, "RequirementsManager.async_process_requirements"),
        (requirements, "RequirementsManager._async_process_requirements"),
        (requirements, "homeassistant.requirements.pip_kwargs"),
    )
    info = "homeassistant/helpers/system_info.py"
    for terminal, tail in PROBES.items():
        for i, (module, entry) in enumerate(yaml_route):
            if entry.startswith("RequirementsManager._") or entry.endswith(
                ".pip_kwargs"
            ):
                continue
            names = tuple(name for _, name in yaml_route[i:])
            yield module, names + tail, requirements, 300, terminal
        # System info is scheduled alongside the warm-up in the same gather.
        yield info, ("async_get_system_info", *tail), info, 77, terminal
    yield (
        info,
        ("async_get_system_info", IMAGE, "os.path.isfile"),
        info,
        81,
        ("homeassistant/util/system_info.py", 12),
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


# Introduce blocking work in a temporary copy. A detector that simply skips these
# functions must fail even when the original source has no findings.
INLINE = {
    "aiobotocore": Control(
        (
            ("import asyncio", "import time"),
            ("await asyncio.sleep(sleep_amount)", "time.sleep(sleep_amount)"),
        ),
        {("AIOWaiter.wait",): (direct(142, "time.sleep"),)},
    ),
    "arq": Control(
        (
            ("from time import time", "from time import sleep, time"),
            ("await asyncio.sleep(0.1)", "sleep(0.1)"),
        ),
        {("Worker._sleep_until_tasks_complete",): (direct(803, "time.sleep"),)},
    ),
    "fastapi": Control(
        (("await run_in_threadpool(open, **values)", "open(**values)"),),
        {("run_endpoint_function",): (direct(214, "builtins.open"),)},
    ),
    "notebook": Control(
        (("await ensure_async(cm.file_exists(path))", "Path(path).is_file()"),),
        {("TreeHandler.get",): (direct(159, "pathlib.Path.is_file"),)},
    ),
    "scrapy": Control(
        (
            ("from scrapy.utils.defer import maybe_deferred_to_future", "import time"),
            ("await maybe_deferred_to_future(d)", "time.sleep(0.1)"),
        ),
        {("CallLaterOnce.wait",): (direct(87, "time.sleep"),)},
    ),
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

# Resolve dynamic callbacks to a known operation before removing the worker.
WORKER = {
    "fastapi": (
        "await run_in_threadpool(dependant.call, **values)",
        "await run_in_threadpool(open, **values)",
    ),
    "flower": (
        "# Wait until task finished and do not raise anything\n        result.get(propagate=False)",
        "import time\n        time.sleep(1)",
    ),
}
