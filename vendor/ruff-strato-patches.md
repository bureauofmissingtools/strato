# Strato Ruff patch ledger

The gitlink at `vendor/ruff` pins [Astral Ruff](https://github.com/astral-sh/ruff/tree/91fe6ce3f2c4b0e3a819c0831651e5b279ce93a9) at `91fe6ce3f2c4b0e3a819c0831651e5b279ce93a9`. The root Cargo workspace excludes this submodule. Verify the pin with `git ls-tree HEAD vendor/ruff` and the checkout with `git submodule status vendor/ruff`.

## Local patches

None. Strato uses the pinned revision's public Rust APIs. The translation layer lives in `crates/strato_ty_adapter/src`.

| Fact | Implementation |
|---|---|
| Parsed modules and semantic queries | `ProjectDatabase`, `parsed_module` and `SemanticModel` over a shared source snapshot |
| Callables, aliases and descriptors | Name and attribute definitions, reaching definitions, inferred types and member lookup. The adapter preserves the file, lexical name and definition offset for local callables. |
| Property and executor queries | The facade queries attribute targets and event loop method identity. Collection also distinguishes accessor roles and the receiver context. |
| Implicit operations | Operator definition queries and protocol member lookup with operation-specific dispatch in `facade/operations.rs` |
| Stubs | Resolved module and member names and annotation identities. The core applies precedence and associates declarations with implementations. |

On upgrade, update this pin and run `cargo test --workspace --locked`, including facade tests, identity and execution regressions, cache parity and the CLI acceptance suite. Any future vendor changes must only expose semantic facts. Record each file, rationale, upstreamability and tests here. Keep blocking policy, propagation and reporting in Strato.
