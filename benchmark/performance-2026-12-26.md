# Fresh, unchanged and edited checks on Linux

[Strato 94faca4](https://github.com/bureauofmissingtools/strato/commit/94faca42ea9c981f7aad3c94431ea2ea9fe8da1a) was faster than async-doctor on unchanged and edited scans in both environments. **The fresh-scan target remains open.** With system packages, Strato took 67% longer fresh, 62% less time unchanged and 50% less time after one edit.

## Against async-doctor 0.2.4

The [per-workload results](linux-2026-12-26-async-doctor.csv) include the peak resident memory of each process and the number of files scanned. Positive time deltas mean Strato was slower.

| Environment | Phase | Strato | async-doctor | Strato wins |
| --- | --- | ---: | ---: | ---: |
| System | Fresh | 9.713 s | 5.806 s | 14/35 |
| System | Unchanged | 0.180 s | 0.470 s | 34/35 |
| System | Edited | 2.802 s | 5.623 s | 35/35 |
| Isolated | Fresh | 4.852 s | 4.663 s | 26/35 |
| Isolated | Unchanged | 0.183 s | 0.198 s | 26/35 |
| Isolated | Edited | 2.052 s | 4.629 s | 34/35 |

The 21 system workloads where Strato admitted installed dependencies accounted for 3.991 s of extra fresh time. The other 14 together saved 84 ms. Isolation removed 52 Strato paths, so dropping installed dependencies to gain speed would cost coverage. SQLAlchemy alone took 1.165 s against 0.763 s in isolation, a gap larger than the aggregate difference. Faster first-party resolution still matters.

The only unchanged loss with system packages was stack-500 at 15.95 ms against 15.64 ms. Peak resident memory across system scans reached 766 MiB for Strato and 415 MiB for async-doctor. The largest unchanged Strato worker retained a high-water mark of 744 MiB, compared with 14 MiB for the largest unchanged async-doctor process. High-water marks include earlier work by a live worker. They do not measure current or combined client and worker memory.

All 1,260 timed or warm-up Strato reports matched their corresponding cache-disabled controls at the same path depth. This checks consistency between Strato invocations. The two tools have different detection coverage.

## Against the previous Strato release build

Medians below are summed across the same 35 workloads in seconds. Each pair of rows uses the baseline and candidate measured in that run. The two cache-disabled columns time the original project and the edited copy independently.

| Run | Build | Fresh | Unchanged | Edited | Uncached | Edited uncached |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Defaults | fae7e18 | 12.034 | 1.734 | 3.401 | 11.150 | 11.239 |
| Defaults | 94faca4 | 11.719 | 0.221 | 3.342 | 11.005 | 10.961 |
| Defaults repeat | fae7e18 | 12.259 | 1.798 | 3.439 | 10.793 | 10.526 |
| Defaults repeat | 94faca4 | 10.899 | 0.209 | 3.144 | 10.263 | 10.282 |
| Explicit syntax cache | fae7e18 | 10.688 | 1.673 | 3.075 | 9.556 | 9.466 |
| Explicit syntax cache | 94faca4 | 9.934 | 0.245 | 2.866 | 9.363 | 9.198 |

All release comparisons preserved report hashes. No edited workload met the confirmed regression threshold of more than 15% and more than 10 ms. Some individual medians increased. In the initial default run, uncached offload rose from 37 to 53 ms and also exceeded the threshold on confirmation. An independent 11-sample check and a second full default run both measured a 7% improvement in that phase. The second full run and explicit syntax cache run passed every phase.

## Profile-guided build

A separate [profile-guided optimization (PGO) experiment](README.md#profile-guided-linux-build) beat async-doctor in the isolated environment on all three phases. The system fresh gap remained. This is a separate build and timing series. Published wheels and standard Cargo builds do not use the training profile.

| Environment | Workloads | Phase | Regular | PGO | async-doctor | PGO wins vs async-doctor |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| System | All | Fresh | 10.360 s | 9.352 s | 6.204 s | 14/35 |
| System | All | Unchanged | 0.196 s | 0.193 s | 0.497 s | 34/35 |
| System | All | Edited | 3.055 s | 2.859 s | 6.028 s | 35/35 |
| System | Held out | Fresh | 4.985 s | 4.484 s | 3.203 s | 11/25 |
| System | Held out | Unchanged | 0.118 s | 0.118 s | 0.347 s | 25/25 |
| System | Held out | Edited | 1.520 s | 1.430 s | 3.187 s | 25/25 |
| Isolated | All | Fresh | 4.773 s | 4.243 s | 4.647 s | 30/35 |
| Isolated | All | Unchanged | 0.180 s | 0.174 s | 0.198 s | 30/35 |
| Isolated | All | Edited | 2.019 s | 1.847 s | 4.561 s | 35/35 |
| Isolated | Held out | Fresh | 2.166 s | 1.926 s | 2.348 s | 22/25 |
| Isolated | Held out | Unchanged | 0.115 s | 0.112 s | 0.134 s | 23/25 |
| Isolated | Held out | Edited | 1.028 s | 0.950 s | 2.346 s | 25/25 |

The [three-way measurements](linux-2026-12-26-pgo.csv) rotate invocation order with one warm-up and three measured rounds. CPUs 0–7 ran the isolated comparison and CPUs 8–15 ran the system comparison. The PGO profile used original and edited copies of ten workloads with caching disabled. LLVM warned about limited value-profiling counters during collection. The profile merged and the resulting binary passed all 35 accuracy scenarios. All 840 PGO reports matched the cache-disabled reference hashes. The 25 held-out workloads were excluded from training.

## What changed

The Linux CLI now starts a worker even for small checks and leaves discovery to the worker. Discovery reads files in parallel, compares current bytes and reuses matching source allocations and hashes. The worker retains its last response in memory. Reuse requires matching settings, source and stub membership, observed resolver inputs, dependency policy and any explicitly enabled syntax artifacts. A miss passes the new manifest to the usual incremental analysis. No derived results go to disk.

Cold dependency lookups can run concurrently. Strato admits files in deterministic order, accounts for file and byte limits, and reuses a prepared row only for the exact preceding membership and file. A separate experiment pruned apparently unreachable dependency candidates. It changed coverage and changed findings on stack-500 and JupyterHub, so it was discarded.

The unchanged result assumes an available worker. Workers expire after 15 idle seconds or 32 checks, with three per Linux user. Small projects now also incur resident memory. Separate tests compared 73 CLI responses and exit codes with cache-disabled controls across edits, expiry and retirement. One request racing retirement ran in the foreground and the next started a new worker.

## How to read the measurements

All times are sums of per-workload median wall times over [35 pinned workloads](README.md). A workload win means a lower measured median. Close races are sensitive to background work. These figures do not describe a single scan or the latency of every repository.

- Linux x86-64 on a Ryzen 9 7950X3D with Python 3.12. Both tools received the same files and the same one-file edit. No benchmark project was installed or executed. The operating system page cache was warm.
- The head-to-head alternated run order on CPUs 0–7 with one warm-up and five measured rounds. Each tool started with a new project copy and tool home per round. Each round timed three separate JSON invocations in order, first fresh, then unchanged, then edited. Strato used default settings plus the workload flags. async-doctor 0.2.4 included non-production files and had an explicit interpreter. The system run used /usr/bin/python3. The isolated run used matching empty project virtual environments. Isolation removes installed dependencies and changes findings. Compare tools within each environment.
- The [release comparison](linux-2026-12-26-release.csv) used the two full-suite commands in the [benchmark instructions](README.md) against fae7e18, with one warm-up, three samples and the runner’s reverse-order confirmations. Defaults ran on CPUs 8–15 in a separate Linux socket namespace and explicit caching on CPUs 0–7. Both builds shared the same cores in each comparison. Other builds ran on the machine. A partial run interrupted by disk pressure was discarded.
- The [accuracy suite](../tests/accuracy/README.md) passed all 35 scenarios, covering 226 required paths, 69 quiet controls and two route checks. This measures the reviewed cases. It does not establish perfect accuracy on arbitrary code.
