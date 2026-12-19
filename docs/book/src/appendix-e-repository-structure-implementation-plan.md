# Contributing

## Report a problem

[Open a report](https://github.com/tasercake/strato/issues/new?template=analysis.yml) for a false positive, missed blocker or confusing diagnostic. Include `strato --version`, target Python, the command, a minimal reproduction with relevant project settings, expected behavior and sanitized output. Remove private paths, credentials and proprietary source. For a documentation issue, [include the page and what you tried](https://github.com/tasercake/strato/issues/new).

## Build and test

From the repository root, use rustup and a current Python virtual environment. Initialize the pinned Ruff checkout before running Cargo.

```bash
git submodule update --init --depth 1 vendor/ruff
cargo build --locked -p strato_cli
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --no-deps -- -D warnings
cargo test --workspace --locked
python -m pip install .
python tests/test_annotations.py
python scripts/pipeline_probes.py target/debug/strato
```

For performance work, [measure the release binary](./validation.md).

## Publishing wheels

[Build and install the wheel](./installation.md#python-installation) in a clean environment. Run `python scripts/wheel_smoke.py` and, with uv installed, `python scripts/wheel_smoke.py --uvx`. The second command resolves the wheel from `dist` with public indexes disabled.

A successful push to `main` publishes a GitHub release containing the tested Linux, macOS and Windows wheels and a hash-checked index. [Publish to PyPI](https://github.com/tasercake/strato/actions/workflows/publish.yml) uses those same wheels and the `pypi` environment. PyPI receives each package version once. To ship a new version, bump `workspace.package.version` in `Cargo.toml` and refresh `Cargo.lock` and `uv.lock`. Use a three-part version such as `0.1.1`.

If an upload is interrupted, retry the original publishing run to keep the artifacts identical. If a released build is broken, pin a known working version, yank the affected release on PyPI and publish a new patch version.

## Build and test the manual

Use mdBook 0.5.4 and mdbook-mermaid 0.17.1 on PATH. On Linux x86-64 the following installs both into a temporary directory. Skip these lines if both tools are already available.

```bash
tools=$(mktemp -d)
installer="$PWD/scripts/install-vercel-docs.sh"
(cd "$tools" && sh "$installer")
export PATH="$tools:$PATH"
```

Run the example checks with Python 3.11+ and an initialized checkout. The browser test uses Playwright and installed Google Chrome. Set `CHROME_BIN` to select a Chromium executable.

```bash
python scripts/check_docs.py target/debug/strato
mdbook build docs/book
python -m pip install playwright==1.51.0
python scripts/check_book.py
mdbook serve docs/book
```

Edit `docs/book/src` and register each page in `SUMMARY.md`. Use relative Markdown links and one H1 followed by H2 sections. Include fixture inputs directly. To regenerate captured output and the fixture index, use `python scripts/check_docs.py target/debug/strato --write` and inspect the diff in `docs/book/examples`. Never edit `docs/book/book` by hand.

## Find the implementation

- [strato_cli](https://github.com/tasercake/strato/tree/main/crates/strato_cli) handles options, rendering, wheels and the [acceptance runner](./appendix-b-acceptance-test-cases.md).
- [strato_core](https://github.com/tasercake/strato/tree/main/crates/strato_core) owns discovery, graph construction, blocking policy, propagation and reports.
- [strato_cache](https://github.com/tasercake/strato/tree/main/crates/strato_cache) stores discovery and syntax artifacts.
- [strato_ty_adapter](https://github.com/tasercake/strato/tree/main/crates/strato_ty_adapter) isolates Ruff and ty APIs. Review the [patch ledger](https://github.com/tasercake/strato/blob/main/vendor/ruff-strato-patches.md) on every pin change. Record any vendor edits there and keep blocking policy in Strato.
- [python/strato](https://github.com/tasercake/strato/tree/main/python/strato) supplies the runtime decorators and typing marker.
