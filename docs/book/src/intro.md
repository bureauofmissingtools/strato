# Install Strato

Strato finds blocking work that an asyncio coroutine reaches through synchronous helpers. A call like `handler() → load_profile() → Path.read_text()` can stall every other task on the same event loop. Strato shows the path without running your application.

**Early alpha.** Start with a small project. [Already installed? Find and fix your first blocking call.](./problem-statement-motivation.md)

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

## Check the installation

```bash
strato check tests/fixtures/a02_transitive_blocking
```

Expect **exit 1**. The fixture deliberately blocks. Look for `STRATO002` at `main.py:7:5` and the chain `handler -> helper -> time.sleep`. Run this second check separately.

```bash
strato check tests/fixtures/a04_to_thread_safe
```

Expect **exit 0**. This fixture passes the blocking function to `asyncio.to_thread`. If you get 2 or 3, check the [exit codes](./supporting-systems.md#exit-codes).

## Python installation

The pure Python `strato` package provides type information and identity decorators on Python 3.7+. Install just those with `python -m pip install .` from the checkout.

To add the CLI to an active Python virtual environment, initialize the submodule as above and build both wheels locally. Use a current build interpreter such as Python 3.12. The native wheel targets the build platform.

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
