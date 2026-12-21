# Library overrides

Strato ships a [catalog of library rules](https://github.com/bureauofmissingtools/strato/tree/main/crates/strato_core/library-overrides) in each binary. For example, aiohttp 3.14.5 opens files synchronously in `CookieJar.save` and `CookieJar.load`. HTTPX 0.28.1 reads a file when constructing `NetRCAuth`. Strato follows these calls through helpers in both ordinary checks and `check --impact`.

## Inspect a release

Run these commands from any directory. They query the installed Strato binary and print JSON without scanning a project.

```bash
strato overrides
strato overrides aiohttp
strato overrides aiohttp 3.14.5 --python-version 3.12
```

Expect exit 0. The first command lists every library and the catalog revision. The second shows one library's general rules, reviewed releases and evidence. The third reports `supported: true` for an exact match on this platform. A known library with no matching release returns `supported: false` and exit 0. Unknown distributions and invalid versions exit with 2.

## How selection works

Strato reads installed distribution metadata in the environment its Python resolver uses. It checks `.dist-info/METADATA` and legacy `.egg-info` records without importing packages. A dependency constraint or lockfile alone cannot establish what is installed. Each scan checks again, including when using `--cache`.

- General rules such as `requests.get` work without metadata. Libraries with only general rules need no version check.
- Version-specific additions, replacements, aliases and removals require an exact [PEP 440](https://peps.python.org/pep-0440/) match. Prereleases, post releases and local builds require separate review. A rule can also restrict the configured Python minor and host platform.
- Strato skips version-specific rules if it finds conflicting versions or inconsistent metadata. An absent package causes no warning.
- [Project settings](./appendix-d-configuration-schema.md#blocking-rules) take precedence. Use the public name in `blocking.remove`. A local implementation with the same name still gets analyzed from source.

To supply metadata explicitly, pass `--site-packages DIR` to either analysis command. Point it at the directory containing the metadata directories, such as the output of a targeted wheel installation. Relative paths start at the working directory. Repeated options combine the supplied directories and replace automatic metadata discovery. They leave import paths unchanged. Use the environment matching the analyzed code.

## Respond to a warning

An unreviewed installed version produces a `library_override` warning. It does not fail a run, even under `--strict` or `--fail-on-warning`. Other coverage problems and findings still count. Inspect [JSON coverage](./appendix-c-output-format-specifications.md#warnings-and-coverage) for the selected versions, platform and catalog revision.

Scans never contact an update server. The warning includes a command to query the latest PyPI build with the same version and Python target. If that command reports support, run `python -m pip install --upgrade strato` in the environment where Strato is installed, or use `uvx strato@latest check .`. Recheck the project with its original options. A [GitHub release](./installation.md#github-release) may have newer rules. Look for `overrides.json` among the release assets.

If coverage is still missing, [request a review](./appendix-e-repository-structure-implementation-plan.md#report-a-problem) with the installed version and a small example. For multiple versions, select the intended environment first.

## Conditional behavior

An installed version alone cannot prove that a deployment sends file-backed responses. When analyzing aiohttp 3.14.5 source, inspect the optional file-payload model with the following command.

```bash
strato overrides aiohttp 3.14.5 --profile file-payload
```

Expect exit 0 and a TOML snippet. The command leaves your project unchanged. Use the [property dispatch rule](./appendix-d-configuration-schema.md#runtime-property-dispatch) only if the stated condition holds and all three definitions are in the analyzed source. Recheck copied rules after an upgrade. An unavailable profile exits with 2.

See [updating the catalog](./appendix-e-repository-structure-implementation-plan.md#update-library-rules) to contribute a correction.
