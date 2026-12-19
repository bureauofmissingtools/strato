# Experiment A · Can better branch information prevent incorrect warnings?

> Historical experiment. Current Strato infers [some of these facts automatically](../../docs/book/src/call-graph-type-resolution.md#guards-on-helper-arguments) and [tracks module initialization](../../docs/book/src/blocking-propagation.md#first-and-repeated-imports). To reproduce the original measurements, use the analyzer and scripts at [`63c95f0`](https://github.com/bureauofmissingtools/strato/tree/63c95f0).

**Yes, in specific cases.** We supplied facts about which branches can run in three real libraries. Strato stopped reporting 36 of 180 reviewed paths. Only four rows disappeared from the default grouped reports. Most of the improvement was in *who gets blamed* for a real blocking operation.

These were manually supplied facts. The experiment measures what the current analyzer can do with that information. It leaves open how often Strato can infer it safely.

| Pinned wheel | Reviewed / all paths | Paths removed | Default groups before → after |
|---|---:|---:|---:|
| AsyncSSH 2.25.0 | 48 / 236 | 32 | 66 → 66 |
| discord.py 2.7.1 | 6 / 6 | 2 | 6 → 4 |
| aiobotocore 3.10.0 | 2 / 2 | 2 | 2 → 0 |
| aioftp 0.28.3 | 9 / 9 | 0 | 9 → 9 |
| aiortc 1.17.2 | 6 / 6 | 0 | 4 → 4 |
| asgiref 3.14.0 | 3 / 3 | 0 | 3 → 3 |
| fsspec 2026.9.0 | 106 / 106 | 0 | 25 → 25 |
| **Total** | **180 / 368** | **36** | **115 → 111** |

**Why this matters for migration planning.** AsyncSSH's upload, download and remote-copy methods share a helper. Its local filesystem checks run only on downloads. Before the probe, Strato named all six entry points. Afterwards only the two download methods remained. Counting affected callers from baseline findings would overstate the reach of those checks threefold. The same three terminal operations still warrant investigation.

**Recommendation.** Start with a narrowly scoped test of `isinstance` guards and arguments with a known concrete class, forwarded unchanged. The two discord.py cases give a conservative starting point. AsyncSSH adds a challenge because a receiver passed as `self` can be a subclass. Keep uncertainty explicit and retain a possible route when the test cannot be settled. Separately evaluate repeated module imports. A single fsspec initializer accounted for 78 suspect paths.

## What we measured

We screened 28 wheels and deliberately selected seven to study different failure modes and plausible positives. We reviewed all expanded reports from six packages, plus the six SFTP client copy methods in AsyncSSH. We left the other 188 AsyncSSH reports unclassified. These are targeted case studies. The 36/180 ratio cannot estimate a general improvement in precision.

An expanded row is a Strato `--all-paths` intervention with a representative explanation. Several rows can share a caller or terminal site. The grouped columns cover all seven packages, including unreviewed paths. The scans analyzed all 357 Python source files in isolation, with 233 warnings and 4,915 unresolved calls. Third-party dependencies were omitted. No recall estimate follows from this review.

The [case notes](review.md) account for all 180 reviewed rows. The [probe](guards.py) adds explicit Boolean arguments to temporary source copies, leaving blocking calls in place. Every changed library was scanned again with the injected facts set to permit the suspect operations. This restored all 36 paths. The checks compare the complete multiset of caller, intervention position, terminal position, diagnostic code and chain, plus the warning list. They detected no collateral changes. Production analyzer code is untouched.

## Reproduce

Use Linux and Python 3.12. The tested release CLI matches the analyzer at `54b4670`. From this worktree's root, point `binary` to an existing build of that revision or initialize the Ruff submodule and build with `cargo build --release --locked -p strato_cli`.

```bash
binary=target/release/strato
wheels=$(mktemp -d)
python3 -m pip download --no-deps --only-binary=:all: --require-hashes \
  -r experiments/precision/wheels.txt --dest "$wheels"
python3 experiments/precision/run.py "$binary" "$wheels" \
  --rows "$wheels/review.tsv" --runtime
```

The TSV gives each intervention, category and call chain. The runner checks the wheel hashes, file coverage and baseline ledger digest. The optional `--runtime` probe executes a few methods extracted from the original pinned discord.py source with a fake download and mocked `open`. Both memory-backed calls skipped `open`. A filename control called it once. Omit the flag for entirely static analysis.
