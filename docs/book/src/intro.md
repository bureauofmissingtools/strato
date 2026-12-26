# Strato

[Strato](https://missingtools.dev/strato/) is a [fast static analyzer](./validation.md#performance-regression-checks) for blocking calls in async Python. It traces calls through chains of synchronous helpers across files without running your app. You can see where one slow request could stall other tasks on the same `asyncio` event loop.

```python
{{#include ../../../tests/fixtures/a02_transitive_blocking/main.py}}
```

## Quickstart

<div id="quickstart-with-uvx">

**Ask your coding agent**

<pre><code class="language-text nohighlight">Run a read-only audit of blocking calls in this project. Report the most actionable performance fixes first. Follow <a href="https://missingtools.dev/strato/docs/audit.md">https://missingtools.dev/strato/docs/<wbr>audit.md</a></code></pre>

**Or run it yourself.** [Install uv](https://docs.astral.sh/uv/getting-started/installation/) and run this from your Python project root.

```bash
uvx strato check .
```

</div>

Strato shows the file, line, and call chain for each finding. Here, `STRATO002` on line 7 traces `handler → helper → time.sleep` and the check exits with code 1. A [clean run](./known-limitations-scope-boundaries.md) covers only the calls Strato could resolve.

On `main`, the [interactive review](./error-reporting-diagnostics.md#review-in-the-terminal) opens in supported terminals. Press **q** to exit or use `--output text` for plain output.

### Advanced

[Run the unstable version or build from source](./installation.md).
