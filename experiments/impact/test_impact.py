"""Check projections against independent rescans on small call graphs."""

import argparse
import tempfile
from itertools import combinations
from pathlib import Path

from impact import Impact
from reproduce import scan


def overlap(binary, root):
    # Three helpers, all eight subsets of fixes. Two entries converge on an
    # identical intervention. A direct blocker must stay in the denominator.
    source = """import asyncio, time
def x(): time.sleep(1)
def y(): time.sleep(1)
def z(): time.sleep(1)
async def shared(): x()
async def a(): await shared()
async def b(): await shared()
async def c(): x(); y()
async def d(): y(); z()
async def e(): x(); y(); z()
async def f(): z(); time.sleep(2)
async def g(): x(); x()
async def offloaded(): await asyncio.to_thread(x)
"""
    file = root / "main.py"
    file.write_text(source)
    report = scan(binary, root)
    index = Impact(report)
    assert len(index.entries) == 7
    assert len(index.rows) == 13
    assert index.summary()["findings_without_helper"] == 1
    assert len({d["fingerprint"] for d in report["diagnostics"]}) < len(index.rows)
    locations = {h.name: h.location for h in index.helpers}
    assert locations.keys() == set("xyz")
    for count in range(4):
        for subset in combinations("xyz", count):
            modified = source
            for name in subset:
                modified = modified.replace(
                    f"def {name}(): time.sleep(1)", f"def {name}(): pass"
                )
            file.write_text(modified)
            after = Impact(scan(binary, root))
            steps = index.plan([locations[name] for name in subset])
            assert sum(step["newly_cleared"] for step in steps) == 7 - len(
                after.entries
            )
            assert (steps[-1]["cumulative"]["findings"] if steps else 0) == 13 - len(
                after.rows
            )
    print("All 8 overlap scenarios matched rescans.")
    report["diagnostics"][0]["additional_paths"] = 1
    try:
        Impact(report)
    except ValueError as exc:
        assert "--all-paths" in str(exc)
    else:
        raise AssertionError("Grouped reports must be rejected")


def alternatives(binary, root):
    source = """import time
def shared(): time.sleep(1)
def left(): shared()
def right(): shared()
def either():
    left()
    right()
async def entry(): either()
"""
    file = root / "main.py"
    file.write_text(source)
    before = scan(binary, root)
    index = Impact(before)
    assert index.plan(["main.py:3"])[0]["newly_cleared"] == 1
    file.write_text(source.replace("def left(): shared()", "def left(): pass"))
    after = scan(binary, root)
    (first,) = before["diagnostics"]
    (last,) = after["diagnostics"]
    assert first["chain"][2]["function"] == "left"
    assert last["chain"][2]["function"] == "right"
    assert first["fingerprint"] == last["fingerprint"]
    print("Alternative route reproduced. Projected 1 entry cleared, observed 0.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    cli = parser.parse_args().binary.resolve(strict=True)
    with tempfile.TemporaryDirectory() as tmp:
        project = Path(tmp)
        (project / "pyproject.toml").write_text("[tool.strato]\n")
        overlap(cli, project)
        alternatives(cli, project)
