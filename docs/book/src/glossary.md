# Glossary

## Reading a report

- **Blocking operation** — synchronous work that can stall the event loop, including waits and I/O.
- **Transitive blocking** — reaching a blocking operation through another callable.
- **Primary location** — the highlighted expression, selected according to the diagnostic code and display strategy.
- **Intervention location** — the call at the async boundary. Use this location to [waive one caller](./suppressions.md#choose-the-line).
- **Terminal location** — the call to the blocking root. A waiver here may affect multiple callers.
- **Finding** — a reported intervention paired with a terminal site. A displayed group can represent several findings.
- **Analysis warning** — a problem encountered during analysis, separate from a blocking finding with warning severity.

## Reading the implementation

- **First-party source** — project code analyzed for executable bodies. External symbols can supply metadata through stubs or the blocking database.
- **Call graph** — callable nodes joined by edges that represent explicit or implicit calls.
- **Phantom node** — an external symbol represented without an analyzed body.
- **Executor boundary** — a wrapper call where Strato treats the selected callback as offloaded.
- **Propagation** — inferring which callers can reach a known blocking root.
- **Strongly connected component (SCC)** — a maximal set of nodes that can all reach one another. Collapsing each component produces a directed acyclic condensation graph.
- **ty** — the Python type checker in the vendored Ruff repository. Its Salsa database memoizes queries within a run.
- **StratoTyFacade** — the adapter that exposes normalized semantic facts to the core.
