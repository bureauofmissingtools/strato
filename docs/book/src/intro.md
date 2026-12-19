# Run Strato

Strato finds blocking work that an asyncio coroutine reaches through synchronous helpers. A call like `handler() → load_profile() → Path.read_text()` can stall every other task on the same event loop. Strato shows the path without running your application.

**Early alpha.** Start with a small project. [Already installed? Find and fix your first blocking call.](./problem-statement-motivation.md)

## Quickstart with uvx

[Install uv](https://docs.astral.sh/uv/getting-started/installation/) and run this command from your Python project root. It checks your project without cloning Strato, compiling Rust or adding a project dependency.

```bash
uvx --isolated --refresh --no-index --find-links https://github.com/tasercake/strato/releases/latest/download/wheels.html --from strato-cli strato check .
```

Each push to `main` that passes CI publishes [a GitHub release](https://github.com/tasercake/strato/releases/latest). The command refreshes the release index and chooses a compatible `strato_cli` wheel in isolation. Prebuilt wheels cover Linux x86-64 (glibc 2.28+), macOS 11+ on Apple silicon and Windows x86-64.

For a first run, [try a small example](./problem-statement-motivation.md) or [interpret a clean report](./known-limitations-scope-boundaries.md). In later examples, replace `check .` at the end of the command with the arguments after `strato`.

**Pin a release for CI.** Copy its tag from [GitHub Releases](https://github.com/tasercake/strato/releases). Replace `releases/latest/download/wheels.html` with `releases/download/<tag>/wheels.html`. Several builds can share one package version. The tag identifies the workflow run and commit.

### Unstable

To run the latest commit on [`main`](https://github.com/tasercake/strato/commits/main/), including changes still going through CI, use the Git source directly. Install Git, rustup and a native linker first.

```bash
uvx --refresh --from "git+https://github.com/tasercake/strato.git@main#subdirectory=crates/strato_cli" strato check .
```

`--refresh` checks the branch for updates. `uvx` fetches the repository and its Ruff submodule, then builds the native CLI from `crates/strato_cli`. The first build can take several minutes. To reproduce a specific commit, replace `@main` with `@` followed by its full SHA.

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

The pure Python `strato` wheel provides type information and identity decorators on Python 3.7+. To install both the decorators and CLI in an active virtual environment from the same release, run the following command. Omit `[cli]` for the decorators alone.

```bash
uv pip install --no-index --find-links https://github.com/tasercake/strato/releases/latest/download/wheels.html "strato[cli]"
```

To build both wheels locally instead, initialize the submodule as above. Use a current build interpreter such as Python 3.12. The native wheel targets the build platform.

```bash
python -m pip install 'maturin>=1.9,<2'
python -m pip wheel --no-deps . -w dist
(cd crates/strato_cli && maturin build --release --locked --out ../../dist)
python -m pip install --no-index --find-links dist 'strato[cli]'
strato --version
```

The extra pins a matching `strato-cli` version. For reproducible builds, use the same Strato revision and project dependencies in development and [CI](./ci.md).

## Check your project

From your Python project root, run `strato check . -v`. Start with the [first finding](./problem-statement-motivation.md), or [inspect coverage](./known-limitations-scope-boundaries.md) if the report is empty.
