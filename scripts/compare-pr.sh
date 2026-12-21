#!/usr/bin/env bash
set -euo pipefail

comparison_error() {
  # Paths and configuration errors can contain Markdown and runner commands.
  local message="$1"
  {
    printf '## Strato · comparison failed\n\n'
    printf '%s\n' "$message" | sed 's/^/    /'
  } >> "$GITHUB_STEP_SUMMARY"
  message=${message//%/%25}
  message=${message//$'\r'/%0D}
  printf '::error title=Strato comparison failed::%s\n' "${message//$'\n'/%0A}"
  exit 2
}

if [[ ! "$BASE" =~ ^[0-9a-f]{40}$ || ! "$HEAD_SHA" =~ ^[0-9a-f]{40}$ ]]; then
  comparison_error "Missing pull request revisions."
fi
if [[ -z "$PROJECT" || "$PROJECT" == /* || "/$PROJECT/" == */../* || "/$PROJECT/" == */.git/* ]]; then
  comparison_error "Choose a project directory inside the repository."
fi

# Strato reads committed trees directly. Leave the caller's checkout and index untouched.
repo=$(mktemp -d "$RUNNER_TEMP/strato-pr.XXXXXXXX")
trap 'rm -rf -- "$repo"' EXIT
git init -q "$repo"
GIT_TERMINAL_PROMPT=0 git -C "$repo" -c credential.helper= -c 'credential.helper=!gh auth git-credential' \
  fetch --no-tags --no-recurse-submodules "$REPOSITORY" "$BASE" "$HEAD_SHA" ||
  comparison_error "Could not fetch both pull request commits. Check contents: read and the job log."
unset GH_TOKEN
mkdir -p -- "$repo/$PROJECT"
cd -- "$repo/$PROJECT"

status=0
"$STRATO" diff "$BASE...$HEAD_SHA" --output github 2>"$repo/.git/strato.log" || status=$?
echo "exit-code=$status" >> "$GITHUB_OUTPUT"
if [[ "$status" == 2 ]]; then
  comparison_error "$(head -c 4096 "$repo/.git/strato.log")"
fi
cat "$repo/.git/strato.log" >&2
if [[ "$status" == 1 && "$STRATO_ADVISORY" == true ]]; then
  exit 0
fi
exit "$status"
