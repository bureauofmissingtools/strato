# Peak memory after narrowing ty queries

Strato's highest default peak fell **12.8%, from 706.4 to 616.3 MiB**. The most memory-intensive workload changed from SQLAlchemy to stack-500. async-doctor 0.2.4 still had a lower suite peak at **416.3 MiB** on SQLAlchemy.

Under the defaults, 24 of 35 workloads used less memory. The median paired reduction was 1.0%. The biggest saving was 140.8 MiB on SQLAlchemy and the biggest increase was 2.0 MiB on FastAPI. Strato used less peak memory than async-doctor on service, offload, aiofiles and aiosqlite.

| Peak RSS (MiB) | Base default | New default | Base explicit | New explicit | async-doctor |
|---|---:|---:|---:|---:|---:|
| sqlalchemy | 706.4 | 565.6 | 706.8 | 563.1 | 416.3 |
| stack-500 | 646.3 | 616.3 | 646.5 | 618.0 | 365.0 |
| streamlit | 352.9 | 341.1 | 355.2 | 338.3 | 233.3 |
| jupyterhub | 332.9 | 324.4 | 333.2 | 325.0 | 178.1 |
| discord.py | 316.0 | 277.2 | 315.6 | 277.4 | 212.9 |
| asyncssh | 264.7 | 251.2 | 266.2 | 251.6 | 169.6 |
| python-telegram-bot | 241.5 | 224.4 | 242.3 | 222.6 | 135.4 |

These are the seven largest workloads by baseline default peak. With the explicit syntax cache, peak RSS fell on 21 of 35 workloads and the median paired reduction was 0.6%. See [all 350 workload, mode and phase comparisons](linux-2026-12-26-inference.csv). The async-doctor figures come from one set of three-phase runs and are repeated in both modes for convenience.

The remaining gap goes beyond keeping a worker alive. With caching disabled on the original sources, the new binary still used 513.0 MiB on stack-500 and 444.0 MiB on SQLAlchemy. Its default median latency after editing stack-500 was 184.7 ms versus 753.3 ms with no cache. Discarding incremental state after each request would give up that advantage.

## Timing and report checks

Median percentage change across the 35 workloads, computed separately for each phase. Negative means faster.

| Mode | Fresh | Unchanged | Edited | Uncached | Edited uncached |
|---|---:|---:|---:|---:|---:|
| Default | −3.8% | +0.2% | −0.9% | −3.8% | −2.6% |
| Explicit | −3.1% | −0.7% | −1.2% | −2.6% | −3.0% |

On SQLAlchemy the default fresh scan went from 691.5 to 578.7 ms and the one-file edit from 181.7 to 166.9 ms. For stack-500 those timings went from 808.9 to 752.0 ms and from 190.9 to 184.7 ms. Unchanged checks were slightly slower on both, by 0.1 and 0.3 ms respectively.

All 35 workloads matched the baseline reports on original and edited inputs in both modes, including both controls. No phase met the threshold for a repeat. The runner repeats any increase above both 15% and 10 ms in reverse order with five samples per build.

An intermediate build (`6532699`) triggered a timing flag on python-telegram-bot during an overlapping accuracy run. The final full runs were sequential. That phase (edited, no cache) went from 238.3 to 217.7 ms with the explicit configuration. The intermediate build also fell back to a wide lookup on every shared base. Distinguishing shared bases from cycles brought the default peak on SQLAlchemy from 635.2 to 565.6 MiB.

Both releases passed the [accuracy suite](../tests/accuracy/README.md). All 35 complete JSON reports matched, including 54,626 diagnostics. The final build also passed 444 Rust tests, 29 Python harness tests, formatting and strict Clippy.

## What changed

[async-doctor 0.2.4](https://github.com/maolonglong/async-doctor/tree/v0.2.4/crates/async_doctor_ty/src) also uses ty. Its [database](https://github.com/maolonglong/async-doctor/blob/v0.2.4/crates/async_doctor_ty/src/db.rs) enables inference for unannotated returns. Its [first pass](https://github.com/maolonglong/async-doctor/blob/v0.2.4/crates/async_doctor_ty/src/extract/pass2.rs) collects definitions. During the second pass it can [reject a read by property name](https://github.com/maolonglong/async-doctor/blob/v0.2.4/crates/async_doctor_ty/src/extract/collector/calls/arguments.rs) before resolving the receiver. Its [constructor lookup](https://github.com/maolonglong/async-doctor/blob/v0.2.4/crates/async_doctor_ty/src/extract/collector/constructors/mro.rs) checks a class body, resolves bases and stops at the first successful path. It can also clear parsed modules and reset the database between batches. The normal 2,500-file reset threshold exceeds the size of every performance workload here.

Strato was asking ty for [every member](https://github.com/astral-sh/ruff/blob/91fe6ce3f2c4b0e3a819c0831651e5b279ce93a9/crates/ty_python_semantic/src/types/list_members.rs) of a specialized type to answer questions such as “which initializer runs?” That makes ty resolve inherited attributes and descriptors that Strato never uses. A diagnostic trace on SQLAlchemy in an empty environment showed about 145,000 entries in roughly 1,500 tables. Suppressing the wide query altogether saved about 200 MiB in a debug build but changed the unresolved-call count. Those diagnostic runs are separate from the release benchmarks.

The [new lookup](../crates/strato_ty_adapter/src/facade/members.rs) asks for the definition of `__init__`, `__new__`, instance `__call__` or `__getitem__` by name. Salsa tracks the class definition, base expressions and binding information. Specializations of the same generic can reuse an unambiguous method identity. If the lookup reaches conflicting bases, an inheritance cycle, a decorated method, a receiver write or a custom metaclass, ty handles the full lookup. Strato still keeps a live database for edits.

An ordinary field read no longer triggers a search for an arbitrary callable. Strato still resolves descriptors, checks decorated definitions and dispatches on concrete receivers. Dropping the decorated-definition check lost 52 Prefect findings in a prototype even though the pinned assertions passed. Comparing the full JSON caught this. The shipped version also has direct tests for inherited cached properties and agreement with ty's full tables.

## Reproduction

Compare locked Linux releases of `2e4f850` and `9584e5c` using the [full commands](README.md) with one warm-up and three measured samples per build. Run both cache modes with `--suite all --fetch --compare-binary PATH`. Each includes both uncached controls. This run used CPUs 0–7 on a shared AMD Ryzen 9 7950X3D, Rust 1.100.1 and Python 3.12.3. Strato ran in a private network namespace with pinned inputs cached. No benchmark project was installed or executed.

For each release run `python3 tests/accuracy/check.py PATH --fetch`. Additionally, hash every validated report with SHA-256 over `json.dumps(report, sort_keys=True).encode()` and compare corresponding hashes. The accuracy check measures agreement on these inputs. It cannot certify unreviewed findings.

We reran async-doctor with the [same measurement procedure](memory-2026-12-26.md) on the same inputs, fresh, unchanged and after the edit. All 315 measured reports were complete with no skipped files. Only RSS is compared across tools. Their diagnostics, coverage and reuse strategies differ. RSS is the maximum process high-water mark in the measured rounds, including Strato’s Linux worker. It can retain an earlier peak across requests. It does not sum processes or measure idle memory.
