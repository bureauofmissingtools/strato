# Summary

# Getting started

- [Strato](intro.md)
- [Find and fix a blocking call](problem-statement-motivation.md)
- [What a clean run means](known-limitations-scope-boundaries.md)
- [Installation options](installation.md)

---

# Using Strato

- [Read diagnostics](error-reporting-diagnostics.md)
- [Prioritize blocking fixes](impact.md)
- [Measure an asyncio workload](runtime.md)
- [Simulate slow filesystem calls](stress.md)
- [Find loops that can starve other tasks](starvation.md)
- [Configure a project](appendix-d-configuration-schema.md)
- [Conditional blocking](conditional-blocking.md)
- [Library overrides](library-overrides.md)
- [Annotations and stubs](blocking-function-database-annotations.md)
- [Executor wrappers](escape-hatches-executor-wrappers.md)
- [Waivers and baselines](suppressions.md)
- [Run in CI](ci.md)

---

# Reference

- [CLI and exit codes](supporting-systems.md)
- [Blocking functions](appendix-a-blocking-function-database.md)
- [JSON and SARIF](appendix-c-output-format-specifications.md)
- [Glossary](glossary.md)

---

# Internals

- [Architecture and Rust API](architecture-overview.md)
- [Design decisions](design-overview.md)
- [Analysis and caching](analysis-pipeline.md)
- [Call graph and type resolution](call-graph-type-resolution.md)
- [Blocking propagation](blocking-propagation.md)
- [Performance and validation](validation.md)
- [Acceptance fixtures](appendix-b-acceptance-test-cases.md)
- [Contributing](appendix-e-repository-structure-implementation-plan.md)
