# Strato product vision

Help small teams make their software much faster, cut compute costs dramatically and keep those gains across releases, even without a dedicated performance engineer.

## What sets Strato apart today

**Static, transitive blocking analysis.** An asyncio handler can look harmless while a helper several calls away blocks the event loop. Strato follows resolved calls across files and shows the path from the handler to the blocking operation. Developers can catch that path locally or in a pull request without running the application or writing a test that exercises it.

**Speed.** Checking a whole project should be fast enough to do after every edit. In our [500-file Linux benchmark](benchmark/performance-2026-12-25.md), the median check took 271 ms after a one-file edit. Protect startup time for a fresh CI job as well as repeated checks during development. A faster scan that silently skips more code is a regression.

## Where we're going

We want Strato to become an agentic performance engineering platform for small teams. Its agents should find expensive work, generate and test patches, and continuously check that improvements hold up.

- **Before release**, monitor each change for regressions. Reproduce the impact under representative load and compare the proposed patch with the original code. Check correctness, latency, throughput and compute cost per unit of useful work.
- **After release**, monitor real traffic for regressions and verify that each fix delivered the expected gains. If performance slips or costs climb, trace the change back to its cause and automatically prepare a tested patch for review.

Today, [Git comparisons](docs/book/src/ci.md) catch new blocking paths and [optional recordings](docs/book/src/runtime.md) measure selected operations in a trusted workload. Continuous production monitoring and automated patching are long-term goals.

## How to make decisions

- **Engineering** — Keep static checks fast and useful on their own. Show the call chain and expose gaps when Strato cannot resolve a target.
- **Research** — Measure the outcome users care about. Moving I/O to a worker can leave that request just as slow while other requests finish sooner. Measure both, and check what the extra workers cost.
- **Marketing** — Show a real call chain and cite [reproducible timings](benchmark/README.md) with the workload and scan phase. Distinguish analyzer speed from application speedups and measured compute savings.
