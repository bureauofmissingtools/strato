#!/usr/bin/env bash
# The comparison action uses two existing checkouts and one installed Strato.
set -euo pipefail
args=()
case "$ONLY_NEW" in
  true) args+=(--only-new) ;;
  false) ;;
  *) echo "only-new must be true or false" >&2; exit 2 ;;
esac
case "$FAIL_ON_COVERAGE_LOSS" in
  true) args+=(--fail-on-coverage-loss) ;;
  false) ;;
  *) echo "fail-on-coverage-loss must be true or false" >&2; exit 2 ;;
esac

reports=$(mktemp -d "$RUNNER_TEMP/strato-diff.XXXXXXXX")
trap 'rm -rf -- "$reports"' EXIT

scan_project() (
  cd -- "$1" || exit 2
  status=0
  strato check . --no-cache --all-paths --output json >"$2" || status=$?
  # Existing findings can fail check on both revisions. Let diff compare them.
  if ((status > 1)); then exit "$status"; fi
)

scan_project "$BASE_PATH" "$reports/base.json"
scan_project "$SCAN_PATH" "$reports/head.json"
strato diff "${args[@]}" "$reports/base.json" "$reports/head.json"
if [[ "$STRICT" == true ]]; then
  cd -- "$SCAN_PATH" || exit 2
  strato check . --explain-coverage --no-cache --strict
fi
