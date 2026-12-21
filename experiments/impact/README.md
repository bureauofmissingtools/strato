# Experiment B — Which blocking helpers should we fix first?

> Historical experiment. Use [`strato check --impact`](../../docs/book/src/impact.md) for current projects. The native command checks alternate routes that this report-only prototype cannot see. To reproduce the original measurements, use the analyzer and scripts at [`63c95f0`](https://github.com/bureauofmissingtools/strato/tree/63c95f0).

**Use the report to shortlist changes. Verify each change by rescanning.** A shared function can touch many async entry points while leaving nearly all of them with other findings. A smaller fix in Jupyter Server cleared exactly the two entries the prototype predicted. A separate test exposed a case where the projection was wrong.

## Baseline

| Pinned Python package | Files | Lines | Expanded findings | Distinct terminal sites | Async entries with findings | Unresolved calls | Import warnings |
|---|---:|---:|---:|---:|---:|---:|---:|
| [Jupyter Server 2.17.0](https://pypi.org/project/jupyter-server/2.17.0/) | 88 | 20,119 | 237 | 62 | 35 | 1,229 | 194 |
| [Prefect 3.4.25](https://pypi.org/project/prefect/3.4.25/) | 723 | 162,062 | 9,315 | 177 | 381 | 4,185 | 1,265 |

Both runs analyzed every Python file under the named package in its wheel. Each isolated tree used default Strato rules, Python 3.12 semantics and no third-party dependencies installed into the tree. Two baseline runs per application produced identical JSON. Missing imports and unknown calls limit coverage. An entry here means the first async function in a reported chain. Several entries may share a fingerprint. Counts describe static explanations, without any estimate of how often the calls execute.

## What the ranking reveals

A helper **affects** an entry if it appears in at least one of its reported chains. The entry is **projected clear** if all its reported chains pass through the helper. This assumes the migration removes all blocking work reached through that helper. The prototype scores synchronous project functions, including properties, anywhere between the async entry and the blocking target. It keeps direct blockers and other findings without a helper in the denominator.

| Helper | Findings through helper | Entries affected | Projected clear |
|---|---:|---:|---:|
| Jupyter · `FileManagerMixin._get_os_path` | 39 | 16 | 1 |
| Jupyter · `FileCheckpoints.checkpoint_path` | 20 | 9 | 0 |
| Jupyter · `SessionManager.connection` | 22 | 6 | 6 |
| Jupyter · `SessionManager.cursor` | 22 | 6 | 6 |
| Jupyter · `kernelspec_model` | 4 | 2 | 2 |
| Prefect · `root_settings_context` | 7,214 | 362 | 146 |
| Prefect · `load_profiles` | 3,633 | 362 | 0 |
| Prefect · `SubprocessASGIServer.start` | 1,412 | 194 | 0 |

**Jupyter Server.** Path validation calls `os.lstat` in `services/contents/fileio.py` at line 303. Checkpoint creation also checks write access in `filecheckpoints.py` at line 116. Fixing only validation leaves other calls. Meanwhile, `cursor` and `connection` cover the same 22 rows, so a second fix adds zero entries. The SQLite connection is lazy and defaults to an in-memory database (`services/sessions/sessionmanager.py` lines 164–165 and 214–231). Measure it before prioritizing a database migration.

**Prefect.** All 7,214 rows through `root_settings_context` involve module execution. It runs when the global settings context initializes (`context.py` lines 905–955). Profile reads and home-directory checks there can be one-time startup costs. Excluding explanations with a `<module>` link as a sensitivity check leaves 2,101 rows and 235 entries. In that subset, temporary server startup touches 194 entries and would clear 142. Its polling, sleep and subprocess operations depend on configuration and whether the server is running (`client/orchestration/__init__.py` lines 229–241 and `server/api/server.py` lines 864–933). Profile cold startup separately before choosing a fix. The full report projects 288 entries cleared by addressing settings initialization and temporary server startup together.

## Testing the projections

- **Real edit in a disposable copy.** We changed `kernelspec_model` in `services/kernelspecs/handlers.py` to offload `os.path.exists` and `glob.glob` with `asyncio.to_thread` and awaited the helper in both handlers. Strato findings fell from **237 to 233**, with flagged entries falling from **35 to 33**. The four projected rows disappeared. All other diagnostics and warnings were identical. An isolated test with a stub handler and URL joiner returned identical models for 16 resource combinations. All 48 traced filesystem calls moved off the event-loop thread. The test did not exercise the complete application or check compatibility with external callers of the changed helper.
- **Overlap control.** All eight subsets of three helper fixes matched fresh scans of a small project. It includes shared fingerprints, repeated calls, a direct blocker and an offloaded path. The prototype counts the union of covered rows and reports incremental gains in the order supplied.
- **Counterexample.** Two synchronous branches called the same blocking function from the same async boundary. Even with `--all-paths`, Strato showed one shortest explanation. Removing the displayed branch was projected to clear one entry. The next scan found the same fingerprint via the other branch, clearing **zero**. Reliable impact claims need another scan or analysis of alternative routes in the graph.

## Reproduce

From the repository root, use Python 3.12 and a release CLI built from `54b4670`. The experiment used an existing release executable with identical analyzer sources, lockfile and Ruff pin. The scripts use the Python standard library. Reproduction downloads two checksum-pinned PyPI wheels and executes only the reviewed Jupyter helper in isolation. It writes the modified source to a temporary directory.

```sh
python3 experiments/impact/test_impact.py target/release/strato
python3 experiments/impact/reproduce.py target/release/strato > /tmp/strato-impact-results.json
diff -u experiments/impact/evidence.json /tmp/strato-impact-results.json
```

To try a different project, save the output of `strato check . --all-paths --output json` to a file. Use an unfiltered project scan. Baselines, waivers and partial selections limit what the prototype can count. The first command below ranks helpers. The second simulates a migration of two helpers by their definition locations from a Jupyter Server scan. Use `--without-modules` to explore sensitivity to module execution.

```sh
python3 experiments/impact/impact.py report.json
python3 experiments/impact/impact.py report.json \
  --fix jupyter_server/services/sessions/sessionmanager.py:225 \
  --fix jupyter_server/services/sessions/sessionmanager.py:214
```

See [the measured counts and example plans](evidence.json). No changes to the analyzer or its cache are required.
