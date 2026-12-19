# Accuracy on pinned Python projects

Does the shortlist point to feasible blocking calls? Which independently identified blocking calls does the analyzer miss? This experiment scores both questions against the same pinned sources. It does not measure latency, frequency or the safety of a suggested fix.

## Run the benchmark

Use Git, Python 3.11 or newer and a Strato binary that supports ranked JSON summaries. Run from the Strato repository root. The default CI job only checks the manifest, review data and runner tests offline.

```bash
python3 experiments/accuracy/benchmark.py --validate-only
python3 -m unittest discover -s experiments/accuracy
```

For a quick online check, select one project. Omit `--project` to run all 37, repeat it to select several, or use `--split development` or `--split heldout`.

```bash
python3 experiments/accuracy/benchmark.py strato --project starlette --out /tmp/starlette.json
```

To compare with 0.2.0 on Linux or macOS, initialize the Ruff submodule and build the candidate. Keep the reports outside the checkout.

```bash
work=$(mktemp -d)
uv venv "$work/release"
uv pip install --python "$work/release/bin/python" strato==0.2.0
cargo build --locked --release -p strato_cli
python3 experiments/accuracy/benchmark.py "$work/release/bin/strato" --out "$work/before.json"
python3 experiments/accuracy/benchmark.py target/release/strato \
  --baseline "$work/before.json" --gate --out "$work/after.json"
```

The runner uses GitHub HTTPS to fetch the exact commit in [manifest.tsv](./manifest.tsv). Each project gets a new temporary directory, a shallow detached checkout and a check from the pinned project root. The runner verifies the commit and reviewed locations, skips symlinks and submodules, and deletes the temporary directory after scoring each project, including on errors. It neither installs project dependencies nor executes the projects. A full comparison downloads each project twice. Set `TMPDIR` to choose the scratch volume.

Each scan uses `strato check . --all-paths --output json --no-cache`. Progress goes to stderr. The JSON records the binary digest, pins, coverage counts, reviewed outcomes, shortlist and gate failures. A scan with waived or baselined findings, missing reviewed files, failed files or inconsistent counts fails the run. Warnings and unresolved calls remain visible. A clean scan cannot rule out other blocking calls.

## How to read the evidence

The development split retains the 13 projects from the [earlier comparison](../audits/). The other 24 projects form a separate evaluation split. Keep this split out of tuning. If a future change uses its cases for development, disclose that reuse and collect a fresh evaluation set before claiming independent results.

The [reviews](./reviews/) contain 540 distinct pairs. Each row identifies an async entry definition and a terminal expression by project-relative file and line. Columns and alternate paths between the same two lines collapse to one observation. A positive means there is a feasible inline blocking operation under the stated conditions. Negatives include impossible branches, offloaded work and nonblocking controls. The evidence column explains the source review. These are agent reviews of code, without human adjudication or production traces.

- **Source** cases were selected by reading the projects independently of analyzer output. The 206 positives form the recall denominator. There are also 101 negative controls.
- **Audit** cases were selected from findings and then checked against source. These include newly ranked candidates reviewed after freezing the analyzer. They help evaluate ranking and regressions. Including them in a recall claim would favor the tools that surfaced them.

`top3_precision` pools the first three candidates with application paths per project, or fewer if available. A project with none contributes no guesses. Each candidate counts once, using its representative entry and example site. For 0.2.0 the runner recovers the representative from the expanded diagnostics using the original grouping and tie order. If any representative lacks a review, precision is unavailable and the gate fails. Review the new pair using method `audit` and rerun both binaries on identical labels. `top3_by_confidence` breaks out the same counts by confidence level. Older releases appear under `unspecified`. All levels count toward the gate. A feasible example says nothing about other paths in that group. A maintenance script or one-time startup operation may qualify without being urgent.

`source_recall` is the fraction of source-selected positives detected. The overall confusion matrix mixes both selection methods. Its precision and recall describe only those reviewed pairs. Unreviewed findings remain unscored. Inspect `projects` for project-specific results and coverage gaps. The project mix and sample sizes limit generalization.

## Gates and exit status

The optional `--gate` requires a baseline report with matching pins, command and review keys. It requires the entire held-out split, fully reviewed top-three precision of at least 95%, source recall of at least 90%, and zero previously correct reviewed pairs becoming incorrect across the selected projects. A change in shortlist order alone is not a pair regression. The [500-file performance benchmark](../../scripts/benchmark.py) runs separately.

| Exit | Meaning |
|---|---|
| 0 | Scans completed and any requested gates passed |
| 1 | Scans completed but at least one requested gate failed |
| 2 | Invalid input, incompatible baseline or incomplete run |

When changing a pin, recheck every affected source location and its evidence. Run both binaries again. Commit only the manifest, reviews, documentation and runner code. Keep downloaded sources and generated reports outside the repository.

## First comparison on 19 December 2026

The Linux 0.2.0 release wheel and the optimized [updated analyzer](https://github.com/bureauofmissingtools/strato/commit/96f6de1) completed all 37 scans. Each analyzed 13,767 files. All shortlisted application examples were reviewed. Sixteen held-out projects supplied at least one such example.

| Measure | 0.2.0 | Updated analyzer |
|---|---:|---:|
| Held-out top-three precision | 32/43 (74.4%) | 38/42 (90.5%) |
| Held-out source recall | 108/144 (75.0%) | 108/144 (75.0%) |
| All projects, top-three precision | 47/64 (73.4%) | 56/63 (88.9%) |
| All projects, source recall | 150/206 (72.8%) | 150/206 (72.8%) |

The rankings improved. All 540 reviewed pair outcomes stayed the same, with zero regressions. The accuracy gate failed both percentage targets. In the new held-out shortlist, 27 of 27 high-confidence examples and 11 of 15 conditional examples were feasible. These are small samples. In particular, the result does not justify ignoring conditional paths.
