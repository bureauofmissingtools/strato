# Glossary

## Reading a report

- **Blocking operation** — synchronous work that can stall the event loop, including waits and I/O.
- **Transitive blocking** — reaching a blocking operation through another callable.
- **Primary location** — the highlighted expression, selected according to the diagnostic code.
- **Intervention location** — the call at the async boundary. Use this location to [waive one caller](./suppressions.md#choose-the-line).
- **Terminal location** — the call to the blocking root. A waiver here may affect multiple callers.
- **Finding** — a reported intervention paired with a terminal site. A displayed group can represent several findings.
- **Analysis warning** — a problem encountered during analysis, separate from a blocking finding with warning severity.
