# Strato manual

Start with `src/SUMMARY.md` for navigation. The manual covers getting started, using Strato and reference material. Keep proposals and historical plans in issue discussions or Git history.

- Edit `src/*.md`. Every page needs a SUMMARY entry because `create-missing = false`. Keep existing public filenames and anchors where possible.
- Use one unnumbered H1, H2 sections and H3 subsections. Use descriptive relative links such as `[Exit codes](./supporting-systems.md#exit-codes)`. Label every fenced block with a language.
- Put the task, command and expected result together. Show exit status, coverage limitations and the inputs required to reproduce results. Keep option descriptions readable on narrow screens.
- Reuse executable fixtures with mdBook includes. Add CLI checks in `scripts/check_docs.py` for new examples. Refresh captures with `python scripts/check_docs.py target/debug/strato --write`, then inspect the diff. Fixture selection fields belong to the harness.
- Describe implemented decisions with evidence. Keep conceptual algorithms distinct from Rust API definitions.
- Keep mdBook's native search, sidebar and keyboard behavior. Edit styles and shortcuts in `theme/`. Never edit generated `book/`.
- Install mdBook with `scripts/install-docs.sh`. Run the example checks, `mdbook build docs/book` and `python scripts/check_book.py` before publishing.
