# Contributing

## Report a problem

[Open a report](https://github.com/bureauofmissingtools/strato/issues/new?template=analysis.yml) for a false positive, missed blocker or confusing diagnostic. Include `strato --version`, target Python, the command, a minimal reproduction with relevant project settings, expected behavior and sanitized output. Remove private paths, credentials and proprietary source. For a documentation issue, [include the page and what you tried](https://github.com/bureauofmissingtools/strato/issues/new).

## Build and test

From the repository root, use rustup and a current Python virtual environment. Cargo fetches Ruff and ty at the revision pinned in the root [Cargo.toml](https://github.com/bureauofmissingtools/strato/blob/main/Cargo.toml).

```bash
cargo build --locked -p strato_cli
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --no-deps -- -D warnings
cargo test --workspace --locked
python -m pip install .
python tests/test_annotations.py
python tests/pipeline_probes.py target/debug/strato
```

For performance work, [measure the release binary](./validation.md).

## Update library rules

1. Open [the catalog directory](https://github.com/bureauofmissingtools/strato/tree/main/crates/strato_core/library-overrides). Edit the normalized distribution's TOML file, or add one. Cargo includes every TOML file in that directory. Set `module` to the import root. Keep only version-independent behavior under `base`.
2. Check the installed source and record the relevant function and reason in `evidence`. Add the exact version to an existing `versions` list only if every rule still holds. Otherwise add a new `[[release]]`. Optional `python` and `platforms` arrays restrict selection to specific minors and platform identifiers such as `3.12` and `linux`. An omitted or empty list covers all targets. Overlapping selectors fail validation.
3. Follow the [HTTPX example](https://github.com/bureauofmissingtools/strato/blob/main/crates/strato_core/library-overrides/httpx.toml) for `rules.blocking` and `rules.aliases`. Use `rules.remove` for general entries that no longer apply. Set `rules.self_returning_context_managers` to replace the list of classes whose `__enter__` returns the same instance. An empty list clears that assumption. Keep deployment-dependent getter mappings in project configuration with documented preconditions.
4. Test the affected call, a safe case and a neighboring unsupported version in the [CLI regression tests](https://github.com/bureauofmissingtools/strato/blob/main/crates/strato_cli/tests/overrides.rs). Run the workspace checks above and inspect the result with [`strato check --explain-coverage`](./library-overrides.md#inspect-a-release).

## Publishing wheels

[Build and install the wheel](./installation.md#python-installation) in a clean environment. Run `python tests/wheel_smoke.py` and, with uv installed, `python tests/wheel_smoke.py --uvx`. The second command resolves the wheel from `dist` with public indexes disabled.

CI runs on pull requests and pushes to `main`. Pushes to `main` also upload SARIF. To ship a version, [create a GitHub release](https://github.com/bureauofmissingtools/strato/releases/new).

1. Target a commit on `main`. Create a unique descriptive tag such as `release-2027-01` for automatic versioning. To choose an exact version, use a newer three-part tag such as `v0.3.0`. An exact tag overrides the automatic rules.
2. Leave the title and notes blank to generate both, or supply either one yourself. Click **Publish release**. Saving a draft, publishing a prerelease or pushing a tag alone skips distribution.
3. Watch [Release](https://github.com/bureauofmissingtools/strato/actions/workflows/release.yml) confirm the version and select the tested wheels. The workflow fills a blank title with `Strato vX.Y.Z`. The Git tag and source manifests stay unchanged.

For the fastest release, wait for [CI](https://github.com/bureauofmissingtools/strato/actions/workflows/ci.yml) to pass on the exact commit on `main`. Each push builds and tests wheels with the predicted automatic version. The release independently calculates the version and can reuse all three wheels from that successful push. It checks the artifact digests, platform filenames, package metadata and library catalog revisions. Pull request builds never qualify.

If CI is still running, artifacts are unavailable or the versions differ, Release runs the full checks and builds fresh wheels with the selected version. This also covers an explicit tag that overrides the prediction.

For a descriptive tag, the workflow starts from the newer of the PyPI version and the previous stable release’s wheels. It reads the first-parent Git history since that release, so each merge appears once. The highest matching rule wins.

| Change | Example | Version bump |
| --- | --- | --- |
| Breaking change | `feat(cli)!: remove an option`, or a line starting with `BREAKING CHANGE:` or `BREAKING-CHANGE:` in the commit body | Minor during `0.x`, major from `1.0.0` onward |
| Feature | A subject starting with `feat:`, `feat(scope):`, `Add `, `Introduce ` or `Redesign ` | Minor |
| Other changes | `Fix a crash` or `docs: clarify installation` | Patch |

Generated notes use the original subjects and link to the full comparison. Standard GitHub merges use the PR title from the merge message. Squash commits ending in `(#123)` link to that PR. Other entries link to the commit. No model or API credits are required.

After verifying that all three builds have the same library catalog revision, the workflow attaches Linux, macOS and Windows wheels and a hash-checked index. [Publish to PyPI](https://github.com/bureauofmissingtools/strato/actions/workflows/publish.yml) uses those same wheels and the `pypi` environment. Each PyPI version can be published once.

If an upload is interrupted, retry the original publishing run to keep the artifacts identical. If a released build is broken, pin a known working version, yank the affected release on PyPI and publish a new patch version.

## Build and test the manual

Use mdBook 0.5.4 and mdbook-mermaid 0.17.1 on PATH. On Linux x86-64 the following installs both into a temporary directory. Skip these lines if both tools are already available.

```bash
tools=$(mktemp -d)
installer="$PWD/scripts/install-docs.sh"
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

Edit `docs/book/src` and register each page in `SUMMARY.md`. Use relative Markdown links and one H1 followed by H2 sections. Include fixture inputs directly. Never edit `docs/book/book` by hand.

The impact and runtime chapters include projects from `docs/book/examples`. The CLI checks use independent fixtures in `tests/cli`. If you change a walkthrough, run its commands in the book project to verify the results. To regenerate captured output and the fixture index, use `python scripts/check_docs.py target/debug/strato --write` and inspect the diff in `docs/book/examples`.

## Find the implementation

- [strato_cli](https://github.com/bureauofmissingtools/strato/tree/main/crates/strato_cli) handles options, rendering, wheels and the [acceptance runner](./appendix-b-acceptance-test-cases.md).
- [strato_core](https://github.com/bureauofmissingtools/strato/tree/main/crates/strato_core) owns discovery, graph construction, blocking policy, propagation and reports.
- [strato_cache](https://github.com/bureauofmissingtools/strato/tree/main/crates/strato_cache) stores discovery and syntax artifacts.
- [strato_ty_adapter](https://github.com/bureauofmissingtools/strato/tree/main/crates/strato_ty_adapter) isolates Ruff and ty APIs. To upgrade, set every Ruff and ty dependency in the root `Cargo.toml` to the same full commit SHA. Run `cargo build -p strato_cli` to refresh `Cargo.lock`, review the lockfile diff and run the [build and test checks](#build-and-test).
- [python/strato](https://github.com/bureauofmissingtools/strato/tree/main/python/strato) supplies the runtime decorators and typing marker.
