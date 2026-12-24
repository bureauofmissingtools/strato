"""Launch one child from a small, clean process to isolate peak RSS.

On Linux a spawned command can inherit the parent's RSS high-water mark.
Keep the corpus, binary hashing and parsed reports in the outer runner.
"""

import resource
import subprocess
import sys
import time

if __name__ == "__main__":
    with open(sys.argv[1], "wb") as report:
        start = time.perf_counter_ns()
        child = subprocess.run(sys.argv[2:], stdout=report, check=False)
        elapsed = time.perf_counter_ns() - start
    peak = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
    print(child.returncode, elapsed, peak // 1024 if sys.platform == "darwin" else peak)
