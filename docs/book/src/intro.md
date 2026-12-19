# Run Strato

Strato finds blocking work that an asyncio coroutine reaches through synchronous helpers. A call like `handler() → load_profile() → Path.read_text()` can stall every other task on the same event loop. Strato shows the path without running your application.

**Early alpha.** Start with a small project. [Already installed? Find and fix your first blocking call.](./problem-statement-motivation.md)

## Quickstart with uvx

[Install uv](https://docs.astral.sh/uv/getting-started/installation/) and run this from your Python project root.

```bash
uvx strato check .
```

`uvx` gets Strato from PyPI and runs it in isolation. No checkout, Rust toolchain or project dependency is required. Wheels cover Linux x86-64 (glibc 2.28+), macOS 11+ on Apple silicon and Windows x86-64. If the package is unavailable on PyPI, use the [GitHub release](#github-release).

[Try a small example](./problem-statement-motivation.md) or [interpret a clean report](./known-limitations-scope-boundaries.md). In later examples, use `uvx strato` wherever you see `strato`.

Use `uvx strato@latest check .` to refresh a cached tool. For CI, pin a tested version such as `uvx strato@0.1.0 check .`.

### Unstable

To run the latest commit on [`main`](https://github.com/tasercake/strato/commits/main/), including changes still going through CI, use the Git source directly. Install Git, rustup and a native linker first.

```bash
uvx --refresh --from "git+https://github.com/tasercake/strato.git@main" strato check .
```

`--refresh` checks the branch for updates. `uvx` fetches the repository and its Ruff submodule, then builds the native CLI from `crates/strato_cli`. The first build can take several minutes. To reproduce a specific commit, replace `@main` with `@` followed by its full SHA.

### GitHub release

Every successful push to `main` produces [tested wheels on GitHub](https://github.com/tasercake/strato/releases/latest). This can be newer than the latest PyPI version. To run that build without compiling locally, use the release index.

```bash
uvx --isolated --refresh --no-index --find-links https://github.com/tasercake/strato/releases/latest/download/wheels.html strato check .
```

To reproduce a specific GitHub build, replace `releases/latest/download` with `releases/download/<tag>`. Use a [release tag](https://github.com/tasercake/strato/releases) that includes the bundled CLI.

## Build from source

Start with Git, rustup and a native linker. The first build downloads the pinned Rust toolchain and compiles Ruff and ty. From an existing checkout, skip the first two commands.

```bash
git clone https://github.com/tasercake/strato.git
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
