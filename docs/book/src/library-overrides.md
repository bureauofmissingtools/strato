# Library overrides

Strato ships a [catalog of library rules](https://github.com/bureauofmissingtools/strato/tree/main/crates/strato_core/library-overrides) in each binary. For example, aiohttp 3.14.5 opens files synchronously in `CookieJar.save` and `CookieJar.load`. HTTPX 0.28.1 reads a file when constructing `NetRCAuth`. Strato follows these calls through helpers in both ordinary checks and `check --impact`.

## Inspect a release

Run `strato check . --explain-coverage` in the project environment. The library catalog lists reviewed versions for your Python target and platform, alongside installed versions when detected. Expect exit 0 when coverage policy passes. For automation, add `--output json` and inspect `catalog.reviewed` and `coverage.library_overrides`.

## How selection works

Strato reads installed distribution metadata in the environment its Python resolver uses. It checks `.dist-info/METADATA` and legacy `.egg-info` records without importing packages. A dependency constraint or lockfile alone cannot establish what is installed. Each scan checks again, even with the syntax cache enabled.

- General rules such as `requests.get` work without metadata. Libraries with only general rules need no version check.
- Version-specific additions, replacements, aliases and removals require an exact [PEP 440](https://peps.python.org/pep-0440/) match. Prereleases, post releases and local builds require separate review. A rule can also restrict the configured Python minor and host platform.
- Strato skips version-specific rules if it finds conflicting versions or inconsistent metadata. An absent package causes no warning.
- [Project settings](./appendix-d-configuration-schema.md#blocking-rules) take precedence. Use the public name in `blocking.remove`. A local implementation with the same name still gets analyzed from source.

When you scan SQLAlchemy itself, Strato also checks whether synchronous `Session.execute` delegates to `Connection.execute`. It requires both implementations in the selected source and a resolved call that passes the connection on to another synchronous operation. This lets Strato flag the session call even when the database driver is chosen at runtime.

To supply metadata explicitly, pass `--site-packages DIR` to `check`. Point it at the directory containing the metadata directories, such as the output of a targeted wheel installation. Relative paths start at the working directory. Repeated options combine the supplied directories and replace automatic metadata discovery. They leave import paths unchanged. Use the environment matching the analyzed code.

## Respond to a warning

An unreviewed installed version produces a `library_override` warning. It does not fail a run, even under `--strict`. Other coverage problems and findings still count. Inspect [JSON coverage](./appendix-c-output-format-specifications.md#warnings-and-coverage) for the selected versions, platform and catalog revision.

Scans never contact an update server. After upgrading Strato, rerun the same check in the same environment to see whether support changed.

If coverage is still missing, [request a review](https://github.com/bureauofmissingtools/strato/issues/new?template=analysis.yml) with the installed version and a small example. For multiple versions, select the intended environment first.

## Review an upgrade

Run the first command in the environment with the old pins. Install the upgraded dependencies in the environment you want to compare, then run the second command against the same source. Use the same Strato binary and Python target. Run the [review script](https://github.com/bureauofmissingtools/strato/blob/main/scripts/review_overrides.py) from a Strato checkout with the paths to both saved reports.

```bash
strato check . --explain-coverage --output json > before.json
strato check . --explain-coverage --output json > after.json
python scripts/review_overrides.py before.json after.json
```

The script lists changed or missing selections and any currently unmatched versions in distribution order. It exits 0 even if review is needed, and 2 for an unreadable report. Only installed distributions with versioned rules are visible. For example, a simulated upgrade to an unreviewed release produces this row.

```text
aiohttp  3.14.5 (matched) -> 3.14.6 (unsupported)
```

Before changing the selector, check the new release's `aiohttp/cookiejar.py` and the public `CookieJar` export. In 3.14.5, `save` calls `open` on line 242 and `load` uses `Path.open` on lines 267 and 275. Record the new source locations, confirm the calls still run synchronously, and test an offloaded call as a control. The script leaves selectors and project dispatch settings unchanged.

## Conditional behavior

An installed version alone cannot tell Strato which subclass a registry selects at runtime. If you can verify that mapping, configure a [property dispatch rule](./appendix-d-configuration-schema.md#runtime-property-dispatch). Recheck the mapping after an upgrade.
