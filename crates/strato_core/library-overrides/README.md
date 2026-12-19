# Library override catalog

Each TOML file describes one Python distribution. Use lowercase distribution names with runs of dots, dashes and underscores collapsed to a dash. The `module` field identifies its Python import root. Cargo embeds every TOML file here in the CLI.

## Patch a release

1. Verify the affected source and note the module, function and observed behavior in `evidence`. For unchanged behavior, add the reviewed version to the corresponding `versions` list. For a change, add a separate `[[release]]` with the full set of differences from `base`. Release blocks do not inherit from other releases.
2. Use exact versions. Limit a block with `python = ["3.12"]` or `platforms = ["linux", "darwin"]` where necessary. Omit selectors that have no bearing on the behavior. Two blocks must never match the same target.
3. Check a positive case, a safe case and a version outside the reviewed set. From the repository root, run the focused checks below, substituting the distribution and version being patched.

```bash
cargo test --locked -p strato_core overrides::
cargo test --locked -p strato_cli --test overrides
cargo run --locked -p strato_cli -- overrides aiohttp 3.14.5 --python-version 3.12
```

[HTTPX](httpx.toml) shows public names, implementation aliases, context managers and an additional blocking constructor. [aiohttp](aiohttp.toml) shows how to keep a conditional property mapping opt-in. For an unconditional entry that no longer applies, put its public qualified name in `release.rules.remove`.

See [selection and warnings](../../../docs/book/src/library-overrides.md) and the [release checklist](../../../docs/book/src/appendix-e-repository-structure-implementation-plan.md#publishing-wheels). The catalog travels with the tested wheels. A PyPI patch needs a new workspace version.
