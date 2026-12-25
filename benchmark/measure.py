"""Launch one child from a small, clean process to isolate peak RSS.

On Linux a spawned command can inherit the parent's RSS high-water mark.
Keep the corpus, binary hashing and parsed reports in the outer runner.
"""

import os
import resource
import subprocess
import sys
import time


def worker_peak(command: list[str]) -> int:
    """Find this check's short-lived Linux worker after the timed command."""
    if sys.platform != "linux" or "--no-cache" in command or not os.path.isdir("/proc"):
        return 0
    expected = b"strato-session\0" + b"".join(os.fsencode(a) + b"\0" for a in command[1:])
    for pid in os.listdir("/proc"):
        if not pid.isdecimal():
            continue
        try:
            if not os.path.samefile(f"/proc/{pid}/exe", command[0]):
                continue
            if not os.path.samefile(f"/proc/{pid}/cwd", "."):
                continue
            with open(f"/proc/{pid}/cmdline", "rb") as args:
                if args.read() != expected:
                    continue
            with open(f"/proc/{pid}/status", encoding="utf-8") as status:
                for line in status:
                    if line.startswith("VmHWM:"):
                        return int(line.split()[1])
        except OSError:
            continue  # Exited or inaccessible process.
    return 0


if __name__ == "__main__":
    with open(sys.argv[1], "wb") as report:
        start = time.perf_counter_ns()
        child = subprocess.run(sys.argv[2:], stdout=report, check=False)
        elapsed = time.perf_counter_ns() - start
    peak = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
    peak = max(peak, worker_peak(sys.argv[2:]))
    print(child.returncode, elapsed, peak // 1024 if sys.platform == "darwin" else peak)
