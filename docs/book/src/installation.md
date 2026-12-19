# Installation options

For a one-off check, follow the [quickstart](./intro.md#quickstart). Prebuilt wheels support Linux x86-64 (glibc 2.28+), macOS 11+ on Apple silicon and Windows x86-64. To use the commands in the rest of the manual without installing Strato, replace `strato` with `uvx strato`.

[Strato 0.2.0](https://github.com/bureauofmissingtools/strato/releases/tag/v0.2.0) includes ranked summaries, `--public-api`, `--details`, `doctor`, `diff`, `record` and `report`. This manual follows `main`. Use the [unstable build](./installation.md#unstable) for path confidence, grouping by shared helper, extended runtime recording, `--fail-on-coverage-loss`, `stress` and `starvation`.

## Unstable

To run the latest commit on [`main`](https://github.com/bureauofmissingtools/strato/commits/main/), including changes still going through CI, use the Git source directly. Install Git, rustup and a native linker first.

```bash
uvx --refresh --from "git+https://github.com/bureauofmissingtools/strato.git@main" strato check .
```

`--refresh` checks the branch for updates. `uvx` fetches the repository and its Ruff submodule, then builds the native CLI from `crates/strato_cli`. The first build can take several minutes. To reproduce a specific commit, replace `@main` with `@` followed by its full SHA.

## GitHub release

The [latest stable GitHub release](https://github.com/bureauofmissingtools/strato/releases/latest) gets the same tested wheels as PyPI. To install directly from GitHub without compiling locally, use the release index. If the release is new, wait for `wheels.html` to appear under **Assets**.

```bash
uvx --isolated --refresh --no-index --find-links https://github.com/bureauofmissingtools/strato/releases/latest/download/wheels.html strato check .
```

To reproduce a specific GitHub build, replace `releases/latest/download` with `releases/download/<tag>`. Use a [release tag](https://github.com/bureauofmissingtools/strato/releases) that includes the bundled CLI.

## Build from source

Start with Git, rustup and a native linker. The first build downloads the pinned Rust toolchain and compiles Ruff and ty. From an existing checkout, skip the first two commands.

```bash
git clone https://github.com/bureauofmissingtools/strato.git
cd strato
git submodule update --init --depth 1 vendor/ruff
cargo install --locked --path crates/strato_cli
strato --version
```

Make sure Cargo's bin directory (usually `~/.cargo/bin`) is on PATH. To try Strato without installing it, substitute `cargo run --locked -p strato_cli --` for `strato` in the commands below, from the repository root.

### Check the installation

```bash
strato check tests/fixtures/a02_transitive_blocking
```

Expect **exit 1**. The fixture deliberately blocks. Look for `STRATO002` at `main.py:7:5` and the chain `handler -> helper -> time.sleep`. Run this second check separately.

```bash
strato check tests/fixtures/a04_to_thread_safe
```

Expect **exit 0**. This fixture passes the blocking function to `asyncio.to_thread`. If you get 2 or 3, check the [exit codes](./supporting-systems.md#exit-codes).

## Python installation

Use `uvx strato@latest check .` to refresh a cached tool. For CI, pin a tested version such as `uvx strato@0.2.0 check .`.

A single `strato` wheel includes the native CLI, decorators and typing marker. To import the decorators in your application, install it in the application's Python environment. The package supports Python 3.7+ on the platforms above.

```bash
python -m pip install strato
strato --version
```

For a local wheel, initialize the submodule as above. Use a current build interpreter such as Python 3.12. From the repository root, run the following commands in a fresh virtual environment.

```bash
python -m pip install 'maturin>=1.9,<2'
maturin build --release --locked --out dist
python -m pip install --no-index --find-links dist strato
strato --version
```

## Check your project

From your Python project root, run `strato check . -v`. Start with the [first finding](./problem-statement-motivation.md), or [inspect coverage](./known-limitations-scope-boundaries.md) if the report is empty.
